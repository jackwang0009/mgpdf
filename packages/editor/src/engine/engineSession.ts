import { ERROR_CODE, EVENT, METHOD, OBJ_LIST_MAX, TRANSFORM_ITEMS_MAX } from '@magpdf/protocol';
import type {
  AboutInfo,
  BarcodeRead,
  BarcodeReadParams,
  BatchCheckResult,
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
  DocCloseParams,
  DocInfo,
  DocSaveParams,
  DocSaveResult,
  DocSaved,
  DocSnapshot,
  DocSnapshotParams,
  DiagnosticsExportResult,
  DiagnosticsPreview,
  EditDeleteParams,
  EditDuplicateParams,
  EditExplodeFormParams,
  EditGroupParams,
  EditRegroupParams,
  EditGroupResult,
  EditSetMetaParams,
  EditUngroupParams,
  EditPasteParams,
  EditPasteResult,
  EditSetClipParams,
  EditInsertShapeParams,
  EditExplodeFormResult,
  EditCropImageParams,
  EditReplaceImageParams,
  EditResult,
  EditSetStyleParams,
  EditSetTextFontParams,
  EditSetTextFontResult,
  EditSetTextParams,
  EditSetTextResult,
  EditTransformEachParams,
  EditTransformParams,
  EditZOrderParams,
  EngineFailed,
  EngineRestored,
  ExportImagesParams,
  ExportImagesStarted,
  ExportOriginalParams,
  FidelityCheckParams,
  FidelityResult,
  FontDocumentParams,
  FontDocumentResult,
  FontSystemResult,
  HistoryJumpParams,
  HistoryList,
  HistoryParams,
  JobDone,
  JobFailed,
  JobKind,
  JobProgress,
  ImageCropInfo,
  ObjDetail,
  ObjGetParams,
  ObjImageCropParams,
  ObjListParams,
  ObjectColors,
  ObjectKind,
  ObjectSummary,
  OcrApplyLayerParams,
  OcrApplyLayersParams,
  OcrClearCacheResult,
  OcrPageKindsParams,
  OcrPageKindsResult,
  OcrPageParams,
  OcrPageResult,
  OptimizeOutcome,
  OptimizeStarted,
  OriginalExported,
  OverlayBase,
  OverlayBaseCut,
  OverlayBasePage,
  PageColors,
  PageDeleteParams,
  PageDeskewParams,
  PageExtractResult,
  PageInfo,
  PageInsertParams,
  PageMoveParams,
  PageRotateParams,
  PageSetCropBoxParams,
  PermissionNeed,
  PickedColor,
  PrintCalibrateParams,
  PrintCheck,
  PrintCheckParams,
  PrintPreview,
  PrintPreviewParams,
  PrintSettings,
  PrintStartParams,
  PrinterCapabilities,
  PrinterCapabilitiesParams,
  PrinterInfo,
  PrinterOffsetParams,
  PrinterPropertiesParams,
  RenderRegionParams,
  RenderRegionResult,
  RenderThumbnailParams,
  RenderThumbnailResult,
  RpcError,
  SplitDetectParams,
  SplitDetectResult,
  SplitGridParams,
  SplitGuess,
  SystemFont,
  TextCheckNumbersParams,
  TextCheckTextParams,
  TextCheckTextResult,
  TextLineParams,
  TextLineResult,
  TransformItem,
  TransformLabel,
  WrongNumbers,
} from '@magpdf/protocol';
import type { TileProvider } from '../canvas/tileProvider';
import { hasBackdrop } from '../document/fieldOrder';
import { BuiltinFontLoader, builtinFaceFor } from '../document/builtinFonts';
import type { BuiltinFontUse, ReadBuiltinFont } from '../document/builtinFonts';
import { matchPdfFont, stripSubsetPrefix } from '../document/fontMatch';
import { newlyOverflowing, overflowStatus } from '../document/textBox';
import { substitutedSentence } from '../document/textStyle';
import { imageFileData } from '../document/imageFile';
import { imageSizeOfBase64 } from '../document/imageSize';
import { componentTitle, isPlaceable } from '../document/components';
import type { ComponentValues, PlaceableComponent } from '../document/components';
import { rgbToHex, swatchColor, wireColor } from '../document/colors';
import type {
  AppColor,
  ObjectColorInfo,
  OriginalColor,
  PageColorList,
  PaintRole,
  PickedColorInfo,
} from '../document/colors';
import type {
  CopiedObjects,
  CutFeedback,
  DissolveResult,
  DocumentEditor,
  EditFeedback,
  MetaPatch,
  MetaTarget,
  RegroupMove,
  PageEditability,
  PageFontList,
  PageObjectMarks,
  PageTransform,
  PathStylePatch,
  ShapeRequest,
  SeamSealRequest,
  SetTextOptions,
  StyleInfo,
  TextFontChange,
  TextFontResult,
  TextInfo,
  TextLineInfo,
  TextCheck,
  TextScope,
} from '../document/documentEditor';
import { isIdentity } from '../document/freeTransform';
import { metaPatcher, scopeAfterRegroup } from '../document/groups';
import {
  applyMatrix,
  composeMatrix,
  displayMatrix,
  invertMatrix,
  pageTransformToUser,
  transformRect,
  userBoxToPageRect,
} from '../document/pageSpace';
import type { Matrix } from '../document/pageSpace';
import { nextAutoOcrPage, ocrContent, ocrLayerLines } from '../document/ocr';
import type { OcrLanguage, OcrPageDone, OcrPageState } from '../document/ocr';
import type { ZOrderTarget } from '../document/zOrder';
import type {
  DocumentSnapshot,
  ImageKind,
  ObjectType,
  PageObject,
  PageSnapshot,
} from '../document/types';
import type { Point, Rect, Size } from '../geometry';
import { format, t } from '../i18n';
import {
  AUTO_CHECK_MAX_PAGES,
  describeIssues,
  startBarcodeCheck,
  summarizeChecks,
} from '../shell/barcodeCheck';
import type { BarcodeCheckRun, PageCheck } from '../shell/barcodeCheck';
import { formatSize } from '../shell/formatSize';
import type {
  BarcodeIssueReport,
  BatchHost,
  BatchParams,
  CalibrationOptions,
  CalibrationRun,
  DiagnosticsHost,
  DroppedFileFailure,
  DroppedFilesResult,
  EditorHost,
  ExportImagesRequest,
  HostNotice,
  NewDocumentSource,
  OverlayHost,
  PasswordHost,
  PasswordRequest,
  PrintHost,
  PrinterMemoryHost,
  PrinterRecord,
  RecentDocument,
  RecentHost,
  RecoverableDocument,
  RecoveryHost,
  RegionImage,
  SplitGrid,
  SplitHost,
  StampLibrary,
  StoredTemplate,
  StoreTemplateOptions,
  TemplateEntry,
  TemplateFolder,
  TemplateHost,
  TemplateImportFailure,
  TemplateImportResult,
  TemplateLibraryHost,
} from '../shell/editorHost';
import type { SettingsHost } from '../settings';
import { findObject } from '../store/editorStore';
import type { EditorStore, StatusAction, StatusTone } from '../store/editorStore';
import {
  addBlockedOnPages,
  documentRestriction,
  isFrozenByPage,
  pageReason,
  readOnlyReason,
} from '../store/pageAccess';
import { pageList, tiltOf } from '../store/tilt';
import { EngineTileProvider } from './engineTileProvider';
import { jobWords } from './jobWords';
import { engineIds, objectId, pageOfObject } from './objectIds';
import { describeError, isEngineRestarted, isRpcError } from './transport';
import type { EngineEvent, EngineTransport } from './transport';

/**
 * 主进程（`template_list`、`store_template`、管理模板的几个命令）给的模板条目。老版本的数据没有后面这几个字段：交给
 * 外壳之前由会话补上默认值（用户自己存的、不带底图、不在共享文件夹里、已经读过预览、能用的模板），外壳里的
 * {@link TemplateEntry} 一定有这些字段。
 */
export type HostTemplateEntry = Omit<
  TemplateEntry,
  'builtin' | 'overlay' | 'folder' | 'pending' | 'problem' | 'locked'
> & {
  readonly builtin?: boolean;
  readonly overlay?: boolean;
  readonly folder?: string | null;
  readonly pending?: boolean;
  readonly problem?: string | null;
  readonly locked?: boolean;
};

function templateEntry(entry: HostTemplateEntry): TemplateEntry {
  return {
    ...entry,
    builtin: entry.builtin === true,
    overlay: entry.overlay === true,
    folder: typeof entry.folder === 'string' ? entry.folder : null,
    pending: entry.pending === true,
    problem: typeof entry.problem === 'string' ? entry.problem : null,
    locked: entry.locked === true,
  };
}

/** 主进程回的导入结果（`template_import` 的返回值、`templates-dropped` 事件）。 */
export interface HostTemplateImport {
  readonly imported: readonly HostTemplateEntry[];
  readonly failures: readonly TemplateImportFailure[];
}

function templateImport(result: HostTemplateImport): TemplateImportResult {
  return { imported: result.imported.map(templateEntry), failures: result.failures };
}

/**
 * 管理模板的主进程命令（见《接口协议》和模板管理的约定）。共享文件夹、模板都按编号找，路径由主进程经手。
 * 给了它，界面上才有“管理模板”、卡片的右键菜单和“共享模板”。
 */
export interface TemplateLibraryCommands {
  /** `template_folders` */
  readonly folders: () => Promise<readonly TemplateFolder[]>;
  /** `template_folder_add`：主进程弹选文件夹的对话框，取消是 null */
  readonly addFolder: () => Promise<readonly TemplateFolder[] | null>;
  /** `template_folder_remove` */
  readonly removeFolder: (id: string) => Promise<readonly TemplateFolder[]>;
  /** `template_shared_list` */
  readonly sharedList: (folder: string) => Promise<{
    readonly templates: readonly HostTemplateEntry[];
    readonly truncated: boolean;
  }>;
  /** `template_preview` */
  readonly preview: (id: string) => Promise<HostTemplateEntry>;
  /** `template_update` */
  readonly update: (id: string, name: string, category: string) => Promise<HostTemplateEntry>;
  /** `template_remove` */
  readonly remove: (id: string) => Promise<void>;
  /** `template_edit`：有打开密码的返回 null，主进程另发要密码的事件 */
  readonly edit: (id: string) => Promise<DocInfo | null>;
  /** `template_export`：返回导出的文件名，取消是 null */
  readonly exportTemplate: (id: string) => Promise<string | null>;
  /** `template_import`：主进程弹打开对话框，取消是 null */
  readonly importTemplates: () => Promise<HostTemplateImport | null>;
  /** 拖进来的文件交给主进程导入，结果走 `templates-dropped` 事件。没有时拖到对话框上什么也不做 */
  readonly importDropped?: (files: readonly File[]) => Promise<HostTemplateImport>;
}

/** “最近打开的文档”的主进程命令。给了它，启动页上才有列表，“文件”菜单里才有“最近打开的文档”。 */
export interface RecentCommands {
  /** `recent_documents` */
  readonly documents: () => Promise<RecentDocument[]>;
  /** `open_recent`：和“打开”对话框一样，有打开密码的返回 null，主进程另发要密码的事件 */
  readonly open: (id: string) => Promise<DocInfo | null>;
  /** `recent_document_remove`：不给编号是全部清空；返回剩下的列表 */
  readonly remove: (id?: string) => Promise<RecentDocument[]>;
}

/** 主进程处理完一批拖进窗口的文件的结果（{@link EngineSessionOptions.openDroppedFiles}）。 */
export interface DroppedFilesOutcome {
  /** 打开了的文档，按拖进来的先后；本来就开着的也在里面 */
  readonly documents: readonly DocInfo[];
  readonly failures: readonly DroppedFileFailure[];
}

export interface EngineSessionOptions {
  readonly transport: EngineTransport;
  readonly store: EditorStore;
  readonly stampLibrary?: StampLibrary;
  /** 偏好设置（主进程的 settings.json），原样交给外壳 */
  readonly settings?: SettingsHost;
  /** 模板库里的模板（`template_list`）：内置模板在前，用户的在后 */
  readonly listTemplates?: () => Promise<readonly HostTemplateEntry[]>;
  /** 新建一份草稿并打开。有打开密码的模板返回 null，草稿等问到密码再打开（见 `passwords`）。 */
  readonly createDocument?: (source: NewDocumentSource) => Promise<DocInfo | null>;
  /** `store_template`：`folder` 是 null 存进“我的模板”；`replace` 为真时换掉那个地方同分类同名的 */
  readonly storeTemplate?: (
    docId: number,
    name: string,
    category: string,
    folder: string | null,
    replace: boolean,
  ) => Promise<HostTemplateEntry>;
  /** 管理模板的主进程命令，见 {@link TemplateLibraryCommands} */
  readonly templateLibrary?: TemplateLibraryCommands;
  /** `recent_templates`：最近从它们新建过文档的模板编号，新的在前 */
  readonly recentTemplates?: () => Promise<readonly string[]>;
  /** “最近打开的文档”的主进程命令，见 {@link RecentCommands} */
  readonly recent?: RecentCommands;
  /**
   * 套打模板（方案 10.6）的三个主进程命令，三个都给了才有“新建套打模板…”。`pickOverlayBase`
   * （`overlay_pick_base`）：主进程弹对话框选空白单据的扫描件或 PDF，返回文件名和第一页的样子，用户取消时是
   * null；`overlayBasePage`（`overlay_base_page`）：选好的文件的另一页；`createOverlay`（`overlay_create`）：
   * 照裁剪、校正做出带底图的新文档并打开。路径由主进程经手，界面不传路径。出错时以可以直接显示的原因拒绝。
   */
  readonly pickOverlayBase?: () => Promise<OverlayBase | null>;
  readonly overlayBasePage?: (page: number) => Promise<OverlayBasePage>;
  readonly createOverlay?: (cut: OverlayBaseCut) => Promise<DocInfo>;
  /**
   * 请主进程弹“打开”对话框并让引擎打开选中的文件；用户取消时返回 null。
   * 路径由主进程经手，界面不传路径（《接口协议》第 2 节：文件对话框由主进程处理）。
   */
  readonly pickDocument: () => Promise<DocInfo | null>;
  /** 主进程知道的、已经开着的文档：启动时命令行给的，或者界面重新加载之前打开的。 */
  readonly listDocuments: () => Promise<readonly DocInfo[]>;
  /**
   * 把拖进窗口的文件交给主进程：主进程取出它们的路径，一个一个让引擎打开（路径只在主进程里，界面不经手）。
   * 返回打开了的文档（本来就开着的也在里面，按拖进来的先后）和没能打开的文件及原因；只有整件事做不成时拒绝。
   * 不给就没有“把 PDF 拖进窗口打开”。
   */
  readonly openDroppedFiles?: (files: readonly File[]) => Promise<DroppedFilesOutcome>;
  /** 上次没有正常退出时开着的文档（崩溃恢复）。不给就不问。 */
  readonly recoverableDocuments?: () => Promise<readonly RecoverableDocument[]>;
  /** 重新打开选中的那几份，返回打开了的；之后主进程不再报可恢复的文档。 */
  readonly recoverDocuments?: (ids: readonly string[]) => Promise<readonly DocInfo[]>;
  /**
   * 另存为：主进程弹对话框，用户选好了地方先调 `prepare`（保存时要写的识别文字层在这里写），再让引擎存到那里；
   * 用户取消时不调 `prepare`，返回 null。路径由主进程经手，界面不传路径。不给就没有另存为。
   */
  readonly saveDocumentAs?: (
    docId: number,
    prepare: () => Promise<void>,
  ) => Promise<DocSaveResult | null>;
  /**
   * 从文件插入页面：主进程弹对话框，让引擎把选中的文件的全部页插在第 `at` 页（`page.insert`）；用户取消时返回
   * null。路径由主进程经手，界面不传路径。不给就没有从文件插入。
   */
  readonly insertPagesFromFile?: (
    docId: number,
    baseVersion: number,
    at: number,
  ) => Promise<EditResult | null>;
  /**
   * 提取页面：主进程弹对话框，让引擎把这几页（`pageId`，按给的先后）存成用户选的新文件（`page.extract`）；用户
   * 取消时返回 null。路径由主进程经手。不给就没有提取。
   */
  readonly extractPages?: (
    docId: number,
    pageIds: readonly number[],
  ) => Promise<PageExtractResult | null>;
  /**
   * 按序号批量生成：主进程让引擎再检查一遍、写出模板，起任务进程，返回任务编号；进度和结果走 `job.*` 事件
   * （方案 3.3、11.7）。检查不通过时拒绝。不给就没有批量生成。
   */
  readonly startBatch?: (
    docId: number,
    total: number,
    start: number,
    step: number,
  ) => Promise<number>;
  /**
   * 按网格拆分：主进程让引擎把这几页写成快照，起任务进程，返回任务编号；进度和结果走 `job.*` 事件（方案 11.7）。
   * 不给就没有拆分。
   */
  readonly startSplit?: (params: SplitGridParams) => Promise<number>;
  /**
   * 打印（方案 9.4）的五个主进程命令，五个都给了才有打印。`listPrinters`（`printers_list`）：系统里的打印机，默认的
   * 在最前；`printerCapabilities`（`printer_capabilities`）、`printerProperties`（`printer_properties`，弹驱动的
   * 设置对话框）问 Windows；`printPreview`（`print_preview`）把一页按设置排在纸上画出来；`startPrint`
   * （`print_start`）让引擎写快照、起任务进程，返回任务编号，打印到文件的打印机用户取消了存到哪里时是 null。
   * 进度和结果走 `job.*` 事件。出错时以可以直接显示的原因拒绝。
   */
  readonly listPrinters?: () => Promise<readonly PrinterInfo[]>;
  readonly printerCapabilities?: (
    params: PrinterCapabilitiesParams,
  ) => Promise<PrinterCapabilities>;
  readonly printerProperties?: (params: PrinterPropertiesParams) => Promise<string | null>;
  readonly printPreview?: (params: PrintPreviewParams) => Promise<PrintPreview>;
  readonly startPrint?: (params: PrintStartParams) => Promise<number | null>;
  /**
   * 打印校准页（《交互设计》6.4），两个都给了（另外五个打印命令也要给齐）打印对话框里才有“打印校准页”。
   * `calibratePrint`（`print_calibrate`）和 `startPrint` 一样起任务进程、返回任务编号，打印到文件的打印机用户取消了
   * 存到哪里时是 null；`rememberPrinterOffset`（`printer_remember_offset`）只记这台打印机的打印偏移。出错时以可以
   * 直接显示的原因拒绝。
   */
  readonly calibratePrint?: (params: PrintCalibrateParams) => Promise<number | null>;
  readonly rememberPrinterOffset?: (params: PrinterOffsetParams) => Promise<void>;
  /**
   * 偏好设置“打印”页（《交互设计》6.8）：`printerMemories`（`printer_memories`）列出记着偏移或纸张的打印机，
   * `forgetPrinter`（`printer_forget`）忘掉一台、返回剩下的；改偏移用 `rememberPrinterOffset`。三个都给了才有这一页。
   */
  readonly printerMemories?: () => Promise<readonly PrinterRecord[]>;
  readonly forgetPrinter?: (printer: string) => Promise<readonly PrinterRecord[]>;
  /**
   * 打印前条码检查（`print_check`，方案 11.5）：引擎把一页按设置排在纸上、渲染成打出来的样子，再读一遍上面的
   * 条码。给了它，打印对话框里就有条码检查（要五个打印命令都给了），按网格拆分完成之后也会自动查一遍新文档。
   * 出错时以可以直接显示的原因拒绝。
   */
  readonly printCheck?: (params: PrintCheckParams) => Promise<PrintCheck>;
  /**
   * 导出为图片（方案 9.1、《接口协议》12.3）。`exportImages`（`export_images`）让主进程问存到哪里、请引擎写快照、
   * 起任务进程，返回任务编号、要写几张和名字，用户取消了选位置时是 null；进度和结果走 `job.*` 事件。
   * `revealExport`（`export_reveal`）在资源管理器里选中某次导出的第一张图。没有 `exportImages`（或 `cancelJob`）就
   * 没有导出；没有 `revealExport` 时做完了的提示上没有“打开文件夹”。出错时以可以直接显示的原因拒绝。
   */
  readonly exportImages?: (params: ExportImagesParams) => Promise<ExportImagesStarted | null>;
  readonly revealExport?: (jobId: number) => Promise<void>;
  /**
   * 导出原图（《交互设计》6.16）。`exportOriginal`（`export_original`）让主进程问引擎这张图是什么格式、弹“另存为”、
   * 让引擎写出去，返回写出的文件名、原图的像素大小和“打开文件夹”用的号，用户取消了选位置时是 null。只读，不改文档。
   * `revealOriginal`（`export_original_reveal`）在资源管理器里选中某次导出的文件。没有 `exportOriginal` 时各处的
   * “导出原图…”灰着；没有 `revealOriginal` 时做完了的提示上没有“打开文件夹”。出错时以可以直接显示的原因拒绝。
   */
  readonly exportOriginal?: (params: ExportOriginalParams) => Promise<OriginalExported | null>;
  readonly revealOriginal?: (exportId: number) => Promise<void>;
  /**
   * 优化保存（方案 9.1、《接口协议》12.3），和另存为一样分两步：主进程先看文档能不能做（已签名、加密的拒绝），弹
   * “另存为”记下选的地方（`choose_optimize_path`）；用户选好了先调 `prepare`（识别文字层在这里写），再
   * `optimize_save`：请引擎把现在的样子写成快照、起任务进程优化着存成另一份文件，返回任务编号和存成的文件名。用户
   * 取消时不调 `prepare`，返回 null。开着的文档不变。进度和结果走 `job.*` 事件（`job.done` 带 `optimized`）。没有它
   * （或 `cancelJob`）就没有优化保存。出错时以可以直接显示的原因拒绝。
   */
  readonly optimizeSave?: (
    docId: number,
    prepare: () => Promise<void>,
  ) => Promise<OptimizeStarted | null>;
  /** 取消任务：主进程结束任务进程，随后来 `job.failed`。 */
  readonly cancelJob?: (jobId: number) => Promise<void>;
  /**
   * 关于和诊断包（方案 13.4）的五个主进程命令，五个都给了才有诊断包。`aboutInfo`（`about_info`）：软件和各组件的
   * 版本；`thirdPartyLicenses`（`third_party_licenses`）：程序旁边的第三方许可声明，开发版没有时是 null；
   * `diagnosticsPreview`（`diagnostics_preview`）：导出前的清单，参数是要附的文档的引擎编号（没有当前文档时
   * null）；`diagnosticsExport`（`diagnostics_export`）：主进程弹保存对话框、写 zip，参数是要附的文档（不附时
   * null）；`revealDiagnostics`（`reveal_diagnostics`）：在资源管理器里显示刚导出的文件。文档按编号找，路径由
   * 主进程经手，界面不传路径。出错时以可以直接显示的原因拒绝。
   */
  readonly aboutInfo?: () => Promise<AboutInfo>;
  readonly thirdPartyLicenses?: () => Promise<string | null>;
  readonly diagnosticsPreview?: (docId: number | null) => Promise<DiagnosticsPreview>;
  readonly diagnosticsExport?: (attachDocId: number | null) => Promise<DiagnosticsExportResult>;
  readonly revealDiagnostics?: () => Promise<void>;
  /** 打开用户手册（`open_manual`，见 {@link EditorHost.openManual}）。 */
  readonly openManual?: NonNullable<EditorHost['openManual']>;
  /**
   * 取一个内置字体文件（`builtin_font`）：编辑框、字体列表要用真的字体显示字样。文件名是字体列表给的。不给（浏览器
   * 里看界面）时用后备字体显示。
   */
  readonly builtinFont?: ReadBuiltinFont;
  /** 订阅“用户要关掉程序”（主进程拦下了关窗）。返回取消订阅的函数。不给就没有关窗前的询问。 */
  readonly exitRequests?: (listener: () => void) => () => void;
  /** 问过之后让主进程真的关掉程序。 */
  readonly exitApp?: () => void;
  /** 打开有密码的文档（《交互设计》6.9）。不给就不问密码。 */
  readonly passwords?: PasswordCommands;
  /**
   * 用权限密码解开一份文档的限制（`unlock_document`，方案 9.4）：主进程请引擎核对（`doc.unlock`），对了记下密码、返回
   * 没有限制的 `DocInfo`。密码不对时以 `E_PASSWORD_WRONG` 拒绝。不给就解不开。
   */
  readonly unlockDocument?: (docId: number, password: string) => Promise<DocInfo>;
}

/**
 * 打开有密码的文档要用的主进程事件和命令。`listen` 订阅“有文档等着输密码”（`password-required`），订阅生效了才完成；
 * `pending`（`pending_passwords`）是已经在等的，启动、界面重新加载时问一次（命令行给的文档在窗口建好之前就打开过
 * 了）；`open`（`open_with_password`）、`cancel`（`cancel_password`）拿号回话，密码不对时 `open` 以
 * `E_PASSWORD_WRONG` 拒绝。
 */
export interface PasswordCommands {
  readonly listen: (listener: (request: PasswordRequest) => void) => Promise<() => void>;
  readonly pending: () => Promise<readonly PasswordRequest[]>;
  readonly open: (token: number, password: string) => Promise<DocInfo>;
  readonly cancel: (token: number) => Promise<unknown>;
}

/** 任务是怎么结束的：做完了、取消了、没做成（原因可以直接显示）。 */
type JobEnd =
  | { readonly kind: 'done'; readonly optimized?: OptimizeOutcome; readonly file?: string }
  | { readonly kind: 'cancelled' }
  | { readonly kind: 'failed'; readonly message: string };

/** 起了的优化保存任务：做完时要说的文件名，和这次顺带写了识别文字层的页数、没写成的那一句。 */
interface Optimization {
  readonly documentId: string;
  /** 开始优化保存时文档改过没有（带无障碍标签的要说一声） */
  readonly changed: boolean;
  readonly name: string;
  readonly layers: number;
  readonly skipped: string | null;
}

/** 在打的一张校准页：任务结束时告诉打印对话框。 */
interface PendingCalibration {
  readonly watching: AbortSignal;
  readonly settle: (end: JobEnd) => void;
}

/** 一页在界面这边的记录。 */
/**
 * `ocr.pageKinds` 一次问几页：每问完一批就开始识别认出的扫描页，不用等整份文档问完。引擎在 PDFium 线程空闲时
 * 才判断，一次一页，不拖慢翻页、渲染。
 */
const PAGE_KIND_BATCH = 16;

/** 排着队等识别的一页。手动要求的有 `done`，识别完了叫它。 */
interface OcrJob {
  readonly document: EngineDocument;
  /** 识别哪一页：记页面本身，不记页序号，排队期间删了页也对得上 */
  readonly page: EnginePage;
  readonly language: OcrLanguage;
  readonly done?: () => void;
}

interface EnginePage {
  readonly pageId: number;
  /** PDF 用户空间到页面坐标的矩阵。要等这一页的旋转和可见区域取到之后才有。 */
  display: Matrix | null;
  /** 上一次取到的矩阵（`display` 作废时不清）：页面转了、裁了，参考线要跟着换算 */
  lastDisplay?: Matrix;
  /** 对象列表取到过没有 */
  loaded: boolean;
  /** 正在取对象列表的那一次的序号；0 表示没有在取。又发起一次时，前一次的结果作废。 */
  loading: number;
  /** 界面上已经先改了、引擎还没有回话的修改命令里，有几条动了这一页 */
  pendingEdits: number;
  /** 有修改在途时到过一份对象列表，没有用（用了会把界面上先改的冲掉）；等修改都有了结果再取一次 */
  reloadAfterEdits: boolean;
  /**
   * 写 OCR 文字层那一步做完后的版本号。那一步的 `doc.changed` 不把这一页的识别结果标成可能过时：
   * 只是叠了一层看不见的字，行框还对得上。应答和事件谁先到都不要紧。
   */
  ocrLayerVersion?: number;
  /** 这一页的文字层是按哪一次识别的结果写的（这次打开期间写的才有）。保存时自动写入文字层看它免得重写 */
  ocrLayerFrom?: OcrPageState;
}

/** 一份由引擎打开的文档在界面这边的记录。 */
interface EngineDocument {
  /** 界面里的文档 id。引擎重启后 `docId` 会变，它不变 */
  readonly id: string;
  /** 另存为之后换成新的 */
  path: string;
  title: string;
  /** 新建草稿第一次保存要选位置。 */
  draft: boolean;
  /** 文件带着无障碍标签（`DocInfo.tagged`） */
  tagged: boolean;
  /** 存盘时“标签可能不完整”说过了（每次打开只说一次） */
  taggedNoted: boolean;
  /** 引擎里的文档编号；引擎重启期间是 null */
  docId: number | null;
  /** 引擎里这份文档的版本号（界面知道的最新值），修改命令的 `baseVersion` 用它 */
  version: number;
  /** 按页序号 */
  pages: EnginePage[];
  /** 页面列表是按哪一版文档排的（`doc.changed` 带来的页面列表，或者打开时的快照） */
  pagesVersion: number;
  /** 等页面列表排到某一版的（删页之后的应答可能比 `doc.changed` 先到） */
  pageWaiters: { readonly version: number; readonly resolve: () => void }[];
  /** 引擎重启后重新载入过几回 */
  restores: number;
  /** 修改命令排着队一条一条发：后一条要带上前一条之后的版本号 */
  queue: Promise<void>;
  /**
   * 刚做出来的对象（置入的组件、骑缝章的第一条、拆开内容组和解散组件拆出来的对象）：它们都出现在对象列表里的时候
   * 选中。解散几页上的组件时分在几页上，几页都列出来了才选。
   */
  selectWhenListed: readonly string[] | null;
  /**
   * 图层面板里把进到的组里的对象拖出去了：第 `version` 版的对象列表回来后，进到第 `page` 页的 `path` 这一层
   * （空的是出组）
   */
  scopeWhenListed: {
    readonly version: number;
    readonly page: number;
    readonly path: readonly string[];
  } | null;
  /** 历史记录：`loading` 在取，`stale` 在取的那份回来之后还要再取一次 */
  history: 'idle' | 'loading' | 'stale';
  /** 套打文档：正在把没取过对象的页一页一页取完（见 `loadRemaining`） */
  loadingRest?: boolean;
  readonly provider: EngineTileProvider;
  readonly editor: DocumentEditor;
  /** 处理过的最新一条 `doc.changed` 的版本号 */
  changedVersion: number;
  /** 等某一版的 `doc.changed` 处理完的（见 `changedAt`） */
  changeWaiters: { readonly version: number; readonly resolve: () => void }[];
  /** 排着队、正在做转正或纠偏的页：做完之前同样的请求不再接 */
  readonly tilting: Set<EnginePage>;
  /** 这次打开期间转正、纠偏过的页：撤销、重做让它变了要重新识别 */
  readonly tilted: Set<EnginePage>;
  /** 撤销、重做进行中时，收集画面变了的页 */
  repaintWatch: Set<EnginePage> | null;
}

/** 识别完了、之后没改过的结果 */
type FreshOcr = OcrPageDone;

/** 转正、纠偏要做的一页：照这次识别的结果转这么多度（正的顺时针；纠偏时没歪是 0） */
interface TiltTarget {
  readonly page: EnginePage;
  readonly result: FreshOcr;
  readonly angle: number;
}

/**
 * 界面这一侧的引擎会话：把引擎打开的文档放进编辑器的 store，给每份文档配一个瓦片来源和一个修改入口，
 * 并跟着引擎的事件走（《接口协议》5.1、5.2、第 7 节）。
 *
 * - **页面和对象**：打开时只取页面列表；一页的旋转、可见区域和对象列表等看到这一页（和它前后各一页）
 *   时才取，几百页的文档不用在打开时全部加载。对象的包围盒从 PDF 用户空间换算成页面坐标。
 * - **修改**：移动、缩放、删除、撤销、重做都发给引擎执行。界面先按预期把对象挪过去（不等引擎），
 *   引擎推送 `doc.changed` 之后重新取这一页的对象，以引擎的为准，画面随之重画；
 *   引擎不接受时界面恢复原状，并告诉用户原因。
 * - **只能叠加内容的页**（方案 2.3）：页面显示之后引擎会在空闲时做保真校验，结论经 `fidelity.result`
 *   推送过来，记在页面快照的 `overlayOnly` 上；工具据此不让修改这一页原有的对象，外壳据此显示提示条。
 *   校验还没做完用户就动手了也没关系：引擎在执行修改命令前自己会校验，不通过就拒绝，界面恢复原状。
 * - **引擎重启**：按路径把文档和新的 `docId` 对上，重新载入；对不上的关掉并告诉用户。
 */
export class EngineSession implements EditorHost {
  private readonly transport: EngineTransport;
  private readonly store: EditorStore;
  private readonly options: EngineSessionOptions;
  private readonly documents = new Map<string, EngineDocument>();
  /** 正在接进来的文档（按 docId），防止同一份文档被接两次 */
  private readonly adopting = new Map<number, Promise<void>>();
  private readonly noticeListeners = new Set<(notice: HostNotice) => void>();
  private readonly issueListeners = new Set<(report: BarcodeIssueReport) => void>();
  /** 拆分之后正在自动检查条码的那一次（同一时间最多一次） */
  private autoCheck: { readonly documentId: string; readonly run: BarcodeCheckRun } | null = null;
  private readonly unsubscribeEvents: () => void;
  private readonly unsubscribeStore: () => void;
  private sequence = 0;
  /** 页面修订号的来源：每次画面变化取一个新值，整个会话里不重复 */
  private revision = 0;
  private loadSequence = 0;
  private disposed = false;
  /** 引擎一次只识别一页（再来一页报 `E_OCR_BUSY`）：界面这边排队，一页识别完再发下一页 */
  private ocrBusy = false;
  /** 用户要求识别的页，排在后台自动识别的前面 */
  private readonly ocrRequests: OcrJob[] = [];
  /** 纠偏在等这一页识别完的 */
  private readonly ocrWaiters = new Map<EnginePage, (() => void)[]>();
  /** 正在识别的那一页 */
  private ocrCurrent: EnginePage | null = null;
  /** 系统字体列表（`font.system`）：整个会话只问一次；问失败了就清掉，下一次再问 */
  private fontList: Promise<readonly SystemFont[]> | null = null;
  /** 装进页面的内置字体；宿主给不了字体文件时没有 */
  private readonly builtinFonts: BuiltinFontLoader | null;

  readonly recovery?: RecoveryHost;
  /** 打开有密码的文档时问密码（见 {@link EditorHost.passwords}）。没给主进程命令时没有。 */
  readonly passwords?: PasswordHost;
  /** 用权限密码解开限制（见 {@link EditorHost.unlockDocument}）。没给主进程命令时没有。 */
  readonly unlockDocument?: (documentId: string, password: string) => Promise<void>;
  /** 等着输密码的，按号 */
  private readonly passwordRequests = new Map<number, PasswordRequest>();
  private readonly passwordListeners = new Set<(request: PasswordRequest) => void>();
  /** 要密码事件的订阅；没有时不问密码 */
  private readonly listeningPasswords?: Promise<() => void>;
  readonly stampLibrary?: StampLibrary;
  readonly settings?: SettingsHost;
  readonly templates?: TemplateHost;
  /** 最近打开过的文档（见 {@link EditorHost.recent}）。主进程没有这几条命令时没有。 */
  readonly recent?: RecentHost;
  /** 套打模板（见 {@link EditorHost.overlay}）。三个主进程命令没有给全时没有。 */
  readonly overlay?: OverlayHost;
  readonly onExitRequest?: (listener: () => void) => () => void;
  readonly exit?: () => void;
  /** 把拖进窗口的文件当 PDF 打开（见 {@link EditorHost.openDroppedFiles}）。主进程没有这条路时没有。 */
  readonly openDroppedFiles?: (files: readonly File[]) => Promise<DroppedFilesResult>;
  /** 从文件插入页面（见 {@link EditorHost.insertPagesFromFile}）。主进程弹不了对话框时没有。 */
  readonly insertPagesFromFile?: (documentId: string, at: number) => Promise<boolean>;
  /** 提取页面（见 {@link EditorHost.extractPages}）。主进程弹不了对话框时没有。 */
  readonly extractPages?: (documentId: string, pages: readonly number[]) => Promise<boolean>;
  /** 按序号批量生成（见 {@link EditorHost.batch}）。主进程起不了任务进程时没有。 */
  readonly batch?: BatchHost;
  /** 按网格拆分（见 {@link EditorHost.split}）。主进程起不了任务进程时没有。 */
  readonly split?: SplitHost;
  /** 打印（见 {@link EditorHost.print}）。五个打印命令没有给全时没有。 */
  readonly print?: PrintHost;
  /** 记着的打印机（见 {@link EditorHost.printerMemory}）。 */
  readonly printerMemory?: PrinterMemoryHost;
  /** 导出为图片（见 {@link EditorHost.exportImages}）。主进程起不了任务进程时没有。 */
  readonly exportImages?: NonNullable<EditorHost['exportImages']>;
  /** 在资源管理器里选中导出的图（见 {@link EditorHost.revealExport}）。 */
  readonly revealExport?: NonNullable<EditorHost['revealExport']>;
  /** 打开用户手册（见 {@link EditorHost.openManual}）。 */
  readonly openManual?: NonNullable<EditorHost['openManual']>;
  /** 导出原图（见 {@link EditorHost.exportOriginal}）。主进程没有这条命令时没有。 */
  readonly exportOriginal?: NonNullable<EditorHost['exportOriginal']>;
  /** 在资源管理器里选中导出的原图（见 {@link EditorHost.revealOriginal}）。 */
  readonly revealOriginal?: NonNullable<EditorHost['revealOriginal']>;
  /** 优化保存（见 {@link EditorHost.optimizeSave}）。主进程起不了任务进程时没有。 */
  readonly optimizeSave?: NonNullable<EditorHost['optimizeSave']>;
  /** 取消任务（见 {@link EditorHost.cancelJob}）。 */
  readonly cancelJob?: (jobId: number) => void;
  /** 关于和诊断包（见 {@link EditorHost.diagnostics}）。五个主进程命令没有给全时没有。 */
  readonly diagnostics?: DiagnosticsHost;
  /** 做完了的任务：`job.done`、`job.failed` 可能比开始任务的返回先到，那样就不再记进度。 */
  private readonly finishedJobs = new Map<number, JobEnd>();
  /** 在打的校准页，按任务编号。 */
  private readonly calibrations = new Map<number, PendingCalibration>();
  /** 起了、还没做完的优化保存，按任务编号。 */
  private readonly optimizations = new Map<number, Optimization>();
  /** 引擎回过“未知方法”的只读方法（还没实现的新功能） */
  private readonly missingMethods = new Set<string>();

  constructor(options: EngineSessionOptions) {
    this.options = options;
    this.transport = options.transport;
    this.store = options.store;
    if (options.stampLibrary) this.stampLibrary = options.stampLibrary;
    if (options.settings) this.settings = options.settings;
    const { listTemplates, createDocument, storeTemplate } = options;
    if (listTemplates && createDocument && storeTemplate) {
      this.templates = {
        list: async () => (await listTemplates()).map(templateEntry),
        create: async (source) => {
          const info = await createDocument(source);
          // 有打开密码的模板：草稿建好了，问到密码再打开
          if (info) await this.adopt(info);
        },
        store: (documentId, name, category, to: StoreTemplateOptions = {}) =>
          this.storeAsTemplate(documentId, (docId) =>
            storeTemplate(docId, name, category, to.folder ?? null, to.replace === true),
          ),
        ...(options.templateLibrary
          ? { library: this.templateLibrary(options.templateLibrary) }
          : {}),
        ...(options.recentTemplates ? { recentTemplates: options.recentTemplates } : {}),
      };
    }
    const { recent } = options;
    if (recent) {
      this.recent = {
        documents: recent.documents,
        open: async (id) => {
          const info = await recent.open(id);
          // 要密码的：问到密码再打开
          if (info) await this.adopt(info);
        },
        remove: recent.remove,
      };
    }
    const { pickOverlayBase, overlayBasePage, createOverlay } = options;
    if (pickOverlayBase && overlayBasePage && createOverlay) {
      this.overlay = {
        pickBase: pickOverlayBase,
        basePage: overlayBasePage,
        create: async (cut) => this.adopt(await createOverlay(cut)),
      };
    }
    const { unlockDocument } = options;
    if (unlockDocument) {
      this.unlockDocument = (documentId, password) =>
        this.unlock(documentId, password, unlockDocument);
    }
    const { openDroppedFiles, insertPagesFromFile, extractPages } = options;
    if (openDroppedFiles) {
      this.openDroppedFiles = (files) => this.openDropped(files, openDroppedFiles);
    }
    if (extractPages) {
      this.extractPages = (documentId, pages) => this.extract(documentId, pages, extractPages);
    }
    if (insertPagesFromFile) {
      this.insertPagesFromFile = (documentId, at) =>
        this.insertFromFile(documentId, at, insertPagesFromFile);
    }
    const { startBatch, startSplit, startPrint, cancelJob, exportImages, revealExport } = options;
    const { optimizeSave } = options;
    if (cancelJob && (startBatch || startSplit || startPrint || exportImages || optimizeSave)) {
      this.cancelJob = (jobId) => void cancelJob(jobId).catch(() => undefined);
    }
    if (exportImages && cancelJob) {
      this.exportImages = (documentId, request) =>
        this.startExport(documentId, request, exportImages);
    }
    if (revealExport) this.revealExport = revealExport;
    if (options.openManual) this.openManual = options.openManual;
    this.builtinFonts = options.builtinFont ? new BuiltinFontLoader(options.builtinFont) : null;
    const { exportOriginal, revealOriginal } = options;
    if (exportOriginal) {
      this.exportOriginal = (documentId, objectId) =>
        this.startOriginalExport(documentId, objectId, exportOriginal);
    }
    if (revealOriginal) this.revealOriginal = revealOriginal;
    if (optimizeSave && cancelJob) {
      this.optimizeSave = (documentId) => this.startOptimize(documentId, optimizeSave);
    }
    if (startBatch && cancelJob) {
      this.batch = {
        check: (documentId, params) => this.checkBatch(documentId, params),
        start: (documentId, params) => this.startBatch(documentId, params, startBatch),
      };
    }
    if (startSplit && cancelJob) {
      this.split = {
        detect: (documentId, page) => this.detectGrid(documentId, page),
        start: (documentId, pages, grid) => this.startSplit(documentId, pages, grid, startSplit),
      };
    }
    const { listPrinters, printerCapabilities, printerProperties, printPreview, printCheck } =
      options;
    const { calibratePrint, rememberPrinterOffset } = options;
    if (listPrinters && printerCapabilities && printerProperties && printPreview && startPrint) {
      const print: PrintHost = {
        printers: listPrinters,
        capabilities: (printer, devmode) =>
          printerCapabilities({ printer, devmode: devmode ?? null }),
        properties: (printer, devmode) => printerProperties({ printer, devmode: devmode ?? null }),
        preview: (documentId, page, settings, width) =>
          this.previewPrint(documentId, page, settings, width, printPreview),
        start: (documentId, pages, settings) =>
          this.startPrint(documentId, pages, settings, startPrint),
      };
      this.print = {
        ...print,
        ...(printCheck
          ? {
              check: (documentId: string, page: number, settings: PrintSettings | null) =>
                this.checkPrintPage(documentId, page, settings, printCheck),
            }
          : {}),
        ...(calibratePrint && rememberPrinterOffset
          ? {
              calibrate: (settings: PrintSettings, calibration: CalibrationOptions) =>
                this.calibrate(settings, calibration, calibratePrint),
              rememberOffset: (printer: string, offsetMm: [number, number]) =>
                rememberPrinterOffset({ printer, offsetMm }),
            }
          : {}),
      };
    }
    const { printerMemories, forgetPrinter } = options;
    if (printerMemories && forgetPrinter && rememberPrinterOffset) {
      this.printerMemory = {
        list: printerMemories,
        setOffset: (printer, offsetMm) => rememberPrinterOffset({ printer, offsetMm }),
        forget: forgetPrinter,
      };
    }
    const { aboutInfo, thirdPartyLicenses, diagnosticsPreview, diagnosticsExport } = options;
    const { revealDiagnostics } = options;
    if (
      aboutInfo &&
      thirdPartyLicenses &&
      diagnosticsPreview &&
      diagnosticsExport &&
      revealDiagnostics
    ) {
      this.diagnostics = {
        about: aboutInfo,
        thirdPartyLicenses,
        preview: (documentId) => diagnosticsPreview(this.engineDocId(documentId)),
        export: (attachDocumentId) => diagnosticsExport(this.engineDocId(attachDocumentId)),
        reveal: revealDiagnostics,
      };
    }
    if (options.exitRequests && options.exitApp) {
      this.onExitRequest = options.exitRequests;
      this.exit = options.exitApp;
    }
    const { recoverableDocuments, recoverDocuments } = options;
    if (recoverableDocuments && recoverDocuments) {
      this.recovery = {
        list: recoverableDocuments,
        resolve: async (ids) => {
          const reopened = await recoverDocuments(ids);
          for (const info of reopened) await this.adopt(info);
        },
      };
    }
    const { passwords } = options;
    if (passwords) {
      this.passwords = {
        subscribe: (listener) => {
          this.passwordListeners.add(listener);
          for (const request of this.passwordRequests.values()) listener(request);
          return () => this.passwordListeners.delete(listener);
        },
        open: async (token, password) => {
          const info = await passwords.open(token, password);
          this.passwordRequests.delete(token);
          // 主进程已经打开了；界面接不进来是另一回事，密码框照样关
          await this.adopt(info).catch((error: unknown) =>
            this.notify('error', format(t.host.openFailed, { reason: describeError(error) })),
          );
        },
        cancel: (token) => {
          this.passwordRequests.delete(token);
          passwords
            .cancel(token)
            .catch((error: unknown) => console.warn('没能告诉主进程不开这一份', error));
        },
      };
      this.listeningPasswords = passwords.listen((request) => this.askPassword(request));
      this.listeningPasswords.catch((error: unknown) =>
        console.error('订阅要密码的事件失败', error),
      );
    }
    this.unsubscribeEvents = this.transport.onEvent((event) => this.onEvent(event));
    this.unsubscribeStore = this.store.subscribe((state, previous) => {
      // 用户又开始了别的任务（批量生成、拆分、打印）：拆分之后的自动检查悄悄停掉，不跟它抢引擎
      if (this.autoCheck && state.runningJob !== null) this.stopAutoCheck();
      if (state.documents === previous.documents) return;
      for (const document of [...this.documents.values()]) {
        const now = state.documents[document.id];
        if (!now) {
          // 标签页关掉之后，把引擎里的文档也关掉
          this.release(document);
        } else {
          const before = previous.documents[document.id];
          if (now.currentPage !== before?.currentPage) {
            // 翻到了别的页：把那一页和前后各一页的对象取过来
            this.ensureAround(document, now.currentPage);
          }
          // 继续自动识别了，或者又认出了扫描页
          if (now.ocrAuto !== before?.ocrAuto) this.pumpOcr();
        }
      }
    });
  }

  /** 管理模板（见 {@link TemplateLibraryHost}）：主进程给的条目补上默认值，编辑模板时把打开的文档接进来。 */
  private templateLibrary(commands: TemplateLibraryCommands): TemplateLibraryHost {
    const { importDropped } = commands;
    return {
      folders: () => commands.folders(),
      addFolder: async () => {
        const folders = await commands.addFolder();
        if (folders) await this.refreshTemplates();
        return folders;
      },
      removeFolder: async (id) => {
        const folders = await commands.removeFolder(id);
        await this.refreshTemplates();
        return folders;
      },
      sharedList: async (folder) => {
        const list = await commands.sharedList(folder);
        return { templates: list.templates.map(templateEntry), truncated: list.truncated };
      },
      preview: async (id) => templateEntry(await commands.preview(id)),
      update: async (id, name, category) =>
        templateEntry(await commands.update(id, name, category)),
      remove: (id) => commands.remove(id),
      edit: async (id) => {
        const info = await commands.edit(id);
        // 有打开密码的模板：问到密码再打开
        if (info) await this.adopt(info);
      },
      exportTemplate: (id) => commands.exportTemplate(id),
      importTemplates: async () => {
        const result = await commands.importTemplates();
        return result === null ? null : templateImport(result);
      },
      ...(importDropped
        ? { importDropped: async (files) => templateImport(await importDropped(files)) }
        : {}),
    };
  }

  /** 把已经开着的文档接进来，还在等密码的接着问。界面启动时调一次。 */
  async attach(): Promise<void> {
    await Promise.all([this.adoptOpen(), this.askPendingPasswords()]);
  }

  /** 开着的文档是不是模板，照主进程现在说的重新标一遍（共享文件夹增减了、另存到了别处）。问不到就保持原样。 */
  private async refreshTemplates(): Promise<void> {
    let open: readonly DocInfo[];
    try {
      open = await this.options.listDocuments();
    } catch {
      return;
    }
    for (const info of open) {
      const document = this.find(info.docId);
      // 问的时候又存到别处去了：这一条已经旧了
      if (document && samePath(info.path, document.path)) {
        this.store.getState().setTemplate(document.id, info.template);
      }
    }
  }

  private async adoptOpen(): Promise<void> {
    const open = await this.options.listDocuments();
    for (const info of open) await this.adopt(info);
  }

  private async askPendingPasswords(): Promise<void> {
    const { passwords } = this.options;
    if (!passwords) return;
    // 订阅上了再问，两头之间来的事件才不会漏
    await this.listeningPasswords?.catch(() => undefined);
    for (const request of await passwords.pending()) this.askPassword(request);
  }

  /** 有一份文档等着输密码了：告诉外壳。同一个号只说一次。 */
  private askPassword(request: PasswordRequest): void {
    if (this.disposed || this.passwordRequests.has(request.token)) return;
    this.passwordRequests.set(request.token, request);
    for (const listener of this.passwordListeners) listener(request);
  }

  async openDocument(): Promise<void> {
    const info = await this.options.pickDocument();
    if (info) await this.adopt(info);
  }

  /**
   * 拖进窗口的文件：主进程一个一个让引擎打开，这里按同样的先后把文档接进来（本来就开着的切过去），所以最后
   * 一份显示在前面。主进程报的打不开，和这边接不进来的（取不到文档的页面信息），一起放进 `failures`。
   */
  private async openDropped(
    files: readonly File[],
    open: NonNullable<EngineSessionOptions['openDroppedFiles']>,
  ): Promise<DroppedFilesResult> {
    const outcome = await open(files);
    const failures: DroppedFileFailure[] = [...outcome.failures];
    let opened = 0;
    for (const info of outcome.documents) {
      try {
        await this.adopt(info);
        opened += 1;
      } catch (error) {
        failures.push({ name: info.title, message: describeError(error) });
      }
    }
    return { opened, failures };
  }

  tileProvider(documentId: string): TileProvider | undefined {
    return this.documents.get(documentId)?.provider;
  }

  documentEditor(documentId: string): DocumentEditor | undefined {
    return this.documents.get(documentId)?.editor;
  }

  waitForEdits(documentId: string): Promise<void> {
    return this.documents.get(documentId)?.queue ?? Promise.resolve();
  }

  /**
   * 保存（方案 9.1、9.2）。排在这份文档的修改命令后面，等它们都有了结果再存。存回原文件是增量保存：原来的字节
   * 不动，改过的追加在后面，签了名的文档签名还有效；引擎写不了增量时（加了密的文档之类）自己退回完整重写。
   * 另存为时主进程弹对话框，由引擎决定怎么存（签了名的增量，别的完整重写）。
   * 成功了状态栏写“已保存”，文档的路径、标题、“已修改”标记随 `doc.saved` 更新；失败弹提示。不会拒绝。
   */
  saveDocument(documentId: string, saveAs: boolean): Promise<boolean> {
    const document = this.documents.get(documentId);
    const saveDocumentAs = this.options.saveDocumentAs;
    if (!document || ((saveAs || document.draft) && !saveDocumentAs)) return Promise.resolve(false);
    return new Promise<boolean>((resolve) => {
      let saved = false;
      this.enqueue(document, [], async () => {
        try {
          const docId = document.docId;
          if (docId === null) {
            const restarting: RpcError = {
              code: ERROR_CODE.E_ENGINE_RESTARTED,
              message: '处理过程中引擎重启',
            };
            throw restarting;
          }
          // 存的是模板本身（路径没变）：说“模板已更新”
          const template = this.store.getState().documents[documentId]?.template;
          // 打开以来改过对象或页面（从自动备份恢复、还没保存的也算）：带无障碍标签的要说一声
          const unsaved = this.store.getState().documents[documentId]?.snapshot.dirty === true;
          const pathBefore = document.path;
          // 保存时自动写入文字层（方案 6.2 第 5 步）：另存为时等用户选好了地方再写，取消了就不写
          let layers = 0;
          let skipped: string | null = null;
          const prepare = async () => {
            ({ layers, skipped } = await this.writeOcrLayersOnSave(document));
          };
          let result: DocSaveResult | null;
          if (saveAs || document.draft) {
            result = await saveDocumentAs!(docId, prepare);
          } else {
            await prepare();
            const params: DocSaveParams = { docId, mode: 'incremental' };
            result = await this.transport.request<DocSaveResult>(METHOD.DOC_SAVE, params);
          }
          // 另存为时用户取消了
          if (!result) return;
          saved = true;
          const done =
            template && samePath(result.path, pathBefore)
              ? layers > 0
                ? format(t.templates.updatedWithLayers, { name: template.name, n: layers })
                : format(t.templates.updated, { name: template.name })
              : layers > 0
                ? format(t.host.savedWithLayers, { name: result.title, n: layers })
                : format(t.host.saved, { name: result.title });
          const { setStatusMessage } = this.store.getState();
          const text =
            skipped === null ? done : format(t.host.savedLayersSkipped, { saved: done, skipped });
          const message = this.withTaggedNote(document, text, unsaved || document.version > 0);
          if (skipped === null) setStatusMessage(message);
          else setStatusMessage(message, 'warning');
        } catch (error) {
          const reason =
            isRpcError(error) && error.code === ERROR_CODE.E_SIGNED_FULL_SAVE
              ? t.host.signedNoSave
              : describeError(error);
          this.notify('error', format(t.host.saveFailed, { name: document.title, reason }));
        } finally {
          resolve(saved);
        }
      });
    });
  }

  /**
   * 带无障碍标签的文档改过对象或页面以后第一次存成了：状态栏那句后面接“标签可能不完整”（每次打开只说一次）。
   */
  private withTaggedNote(document: EngineDocument, message: string, changed: boolean): string {
    if (!document.tagged || document.taggedNoted || !changed) return message;
    document.taggedNoted = true;
    return format(t.host.savedTagged, { saved: message });
  }

  /**
   * 保存时自动写入文字层（方案 6.2 第 5 步，偏好设置 `ocrWriteOnSave`）：后台认出的扫描页里，识别完了、识别出了字、
   * 识别之后没改过的，还没有按这次的结果写过文字层的，一起写成一步修改（`ocr.applyLayers`，可以撤销）。
   * 手动识别的普通页面和本来就有文字层的页不写（要写的话点「写入文字层」）。连添加都不行的页不写（写了整批都被
   * 拒绝）。在保存（或者存为模板）的那个排队任务里调，前面的修改都已经有了结果。返回写了几页（`layers`）、连添加都
   * 不行而没写的是哪几页、为什么（`skipped`）；写不成交给 `failed` 说原因（缺省弹保存时的那一句），照样保存。
   */
  private async writeOcrLayersOnSave(
    document: EngineDocument,
    failed = (reason: string) => {
      this.notify('error', format(t.ocr.layerFailedOnSave, { reason }));
    },
  ): Promise<{ layers: number; skipped: string | null }> {
    const none = { layers: 0, skipped: null };
    const state = this.store.getState();
    const doc = state.documents[document.id];
    if (!state.settings.ocrWriteOnSave || !doc) return none;
    const skipped: number[] = [];
    const pending = (doc.ocrAuto?.scanPages ?? []).flatMap((index) => {
      const page = document.pages[index];
      const result = doc.ocr?.[index];
      if (!page || result?.status !== 'done' || result.lines.length === 0 || result.stale)
        return [];
      if (page.ocrLayerFrom === result) return [];
      if (readOnlyReason(doc.snapshot.pages[index]) !== null) {
        skipped.push(index);
        return [];
      }
      return [{ page, result }];
    });
    const blocked = addBlockedOnPages(doc, skipped);
    const note = blocked === null ? null : format(t.ocr.layerSkipped, { blocked });
    if (pending.length === 0) return { layers: 0, skipped: note };
    // 整份文档不许修改：一页也写不进去
    const restricted = documentRestriction(doc, 'modify');
    if (restricted !== null) {
      return { layers: 0, skipped: format(t.ocr.layerSkipped, { blocked: restricted }) };
    }
    const previous = pending.map(({ page }) => page.ocrLayerVersion);
    try {
      await this.command(document, METHOD.OCR_APPLY_LAYERS, (docId, baseVersion) => {
        for (const { page } of pending) page.ocrLayerVersion = baseVersion + 1;
        const lines = ocrLayerLines(pending.map(({ result }) => result));
        const params: OcrApplyLayersParams = {
          docId,
          baseVersion,
          pages: pending.map(({ page, result }, i) => ({
            pageId: page.pageId,
            language: result.language,
            lines: lines[i]!,
          })),
        };
        return params;
      });
    } catch (error) {
      pending.forEach(({ page }, i) => {
        const version = previous[i];
        if (version === undefined) delete page.ocrLayerVersion;
        else page.ocrLayerVersion = version;
      });
      if (isEngineRestarted(error)) throw error;
      // 有页连添加都不行、界面还不知道（没校验完）：请引擎校验，下次保存就绕开它
      if (isReadOnlyRefusal(error)) {
        this.askFidelity(
          document,
          pending.map(({ page }) => page),
        );
      }
      failed(describeError(error));
      return { layers: 0, skipped: note };
    }
    for (const { page, result } of pending) page.ocrLayerFrom = result;
    return { layers: pending.length, skipped: note };
  }

  /**
   * 识别一页的文字（方案 6.2）。引擎一次只识别一页，所以排进识别的队列：排在后台自动识别的前面，正在识别的
   * 那一页识别完就轮到它。这一页已经在识别（或者排着队）时什么也不做。识别的过程见 {@link runOcr}。
   */
  recognizePage(documentId: string, index: number, language: OcrLanguage): Promise<void> {
    const document = this.documents.get(documentId);
    if (!document || !document.pages[index]) return Promise.resolve();
    if (this.store.getState().documents[documentId]?.ocr?.[index]?.status === 'running') {
      return Promise.resolve();
    }
    this.store.getState().setOcrPage(documentId, index, { status: 'running', language });
    const page = document.pages[index];
    return new Promise((done) => {
      this.ocrRequests.push({ document, page, language, done });
      this.pumpOcr();
    });
  }

  /**
   * 引擎空着就开始识别下一页：先做用户要求的，再按 {@link nextAutoJob} 做后台自动识别。识别面板改 store 里的
   * `ocrAuto` 暂停、继续；继续时 store 的订阅叫它。暂停时正在识别的那一页照样识别完。
   */
  private pumpOcr(): void {
    if (this.ocrBusy || this.disposed) return;
    const job = this.ocrRequests.shift() ?? this.nextAutoJob();
    if (!job) return;
    this.ocrBusy = true;
    this.ocrCurrent = job.page;
    void this.runOcr(job.document, job.page, job.language)
      .then((code) => {
        // 模型或运行时不可用：一页一页试下去都是同样的结果，先把这份文档的自动识别停下
        if (code === ERROR_CODE.E_OCR_UNAVAILABLE && !job.done) {
          this.store.getState().setOcrAutoPaused(job.document.id, true);
        }
      })
      .finally(() => {
        this.ocrBusy = false;
        this.ocrCurrent = null;
        job.done?.();
        const waiting = this.ocrWaiters.get(job.page);
        this.ocrWaiters.delete(job.page);
        for (const resolve of waiting ?? []) resolve();
        this.pumpOcr();
      });
  }

  /**
   * 后台自动识别的下一页：活动文档优先；一份文档里当前页优先，然后往后，最后回头识别前面的页
   * （{@link nextAutoOcrPage}）。暂停了的、引擎重启期间的文档跳过。
   */
  private nextAutoJob(): OcrJob | null {
    const state = this.store.getState();
    const documents = [...this.documents.values()].sort(
      (a, b) => Number(b.id === state.activeDocumentId) - Number(a.id === state.activeDocumentId),
    );
    for (const document of documents) {
      const doc = state.documents[document.id];
      if (document.docId === null || !doc?.ocrAuto || doc.ocrAuto.paused) continue;
      const index = nextAutoOcrPage(doc.ocrAuto, doc.ocr, doc.currentPage);
      const page = index === null ? undefined : document.pages[index];
      if (page) return { document, page, language: state.ocrLanguage };
    }
    return null;
  }

  /**
   * 识别一页。先等这份文档在途的修改都有了结果，识别的就是改过之后的样子。引擎在 PDFium 线程上把这一页
   * 渲染好就交给后台线程推理，识别期间照样能翻页、修改。结果按页序号记进 store（记的时候这一页在第几页
   * 就记在第几页，删掉了就不记）；识别期间这一页又改了的话，结果标成“可能过时”。失败了记下原因，返回错误码。
   */
  private async runOcr(
    document: EngineDocument,
    page: EnginePage | undefined,
    language: OcrLanguage,
  ): Promise<number | null> {
    const documentId = document.id;
    const indexOf = () => (page ? document.pages.indexOf(page) : -1);
    if (this.documents.get(documentId) !== document || indexOf() < 0) return null;
    this.store.getState().setOcrPage(documentId, indexOf(), { status: 'running', language });
    const started = performance.now();
    // 记的是页面的修订号；页挪了位置修订号也会变，那样的结果也标成可能过时（宁可多标）
    const revision = () =>
      this.store.getState().documents[documentId]?.snapshot.pages[indexOf()]?.revision;
    try {
      await document.queue;
      if (document.docId === null || !page || indexOf() < 0) {
        throw { code: ERROR_CODE.E_ENGINE_RESTARTED, message: t.ocr.engineRestarting };
      }
      const before = revision();
      const params: OcrPageParams = { docId: document.docId, pageId: page.pageId, language };
      const result = await this.transport.request<OcrPageResult>(METHOD.OCR_PAGE, params);
      const index = indexOf();
      if (this.documents.get(documentId) !== document || index < 0) return null;
      this.store.getState().setOcrPage(documentId, index, {
        status: 'done',
        language,
        ...ocrContent(result),
        elapsedMs: Math.round(performance.now() - started),
        cached: result.cached,
        stale: revision() !== before,
        ...tiltOf(result),
      });
      return null;
    } catch (error) {
      const index = indexOf();
      if (this.documents.get(documentId) !== document || index < 0) return null;
      this.store.getState().setOcrPage(documentId, index, {
        status: 'failed',
        language,
        message: describeError(error),
      });
      return isRpcError(error) ? error.code : null;
    }
  }

  /** 界面里的文档 id 对应的引擎文档编号；不是引擎打开的文档、引擎重启期间时是 null。 */
  private engineDocId(documentId: string | null): number | null {
    return documentId === null ? null : (this.documents.get(documentId)?.docId ?? null);
  }

  /** 清空识别缓存（见 {@link EditorHost.clearOcrCache}）。 */
  async clearOcrCache(): Promise<void> {
    try {
      const result = await this.transport.request<OcrClearCacheResult>(METHOD.OCR_CLEAR_CACHE, {});
      const kb = result.bytes / 1024;
      const size = kb < 1024 ? `${Math.max(1, Math.round(kb))} KB` : `${(kb / 1024).toFixed(1)} MB`;
      this.store
        .getState()
        .setStatusMessage(
          result.files === 0
            ? t.ocr.cacheEmpty
            : format(t.ocr.cacheCleared, { n: result.files, size }),
        );
    } catch (error) {
      this.notify('error', format(t.ocr.cacheClearFailed, { reason: describeError(error) }));
    }
  }

  /**
   * 问引擎哪些页是扫描页（方案 6.1），一批一批问；每问完一批就把认出的扫描页记进 store，后台自动识别随之开始，
   * 不用等整份文档问完。引擎重启打断了的话，重启之后从头再问（{@link onRestored}）。
   */
  private async checkPageKinds(document: EngineDocument): Promise<void> {
    // 记扫描页本身，存进 store 时再换成页序号：问的过程中可能删了页
    const scans: EnginePage[] = [];
    const all = [...document.pages];
    for (let start = 0; start < all.length; start += PAGE_KIND_BATCH) {
      const docId = document.docId;
      if (docId === null || this.documents.get(document.id) !== document) return;
      const pages = all.slice(start, start + PAGE_KIND_BATCH);
      const params: OcrPageKindsParams = { docId, pageIds: pages.map((page) => page.pageId) };
      let result: OcrPageKindsResult;
      try {
        result = await this.transport.request<OcrPageKindsResult>(METHOD.OCR_PAGE_KINDS, params);
      } catch (error) {
        if (!isEngineRestarted(error)) console.error('ocr.pageKinds 失败', error);
        return;
      }
      if (docId !== document.docId || this.documents.get(document.id) !== document) return;
      result.pages.forEach((entry, offset) => {
        const page = pages[offset]!;
        if (entry.kind === 'scan') scans.push(page);
        // 信息面板的“页面”要写扫描页
        const at = document.pages.indexOf(page);
        const { kind } = entry;
        if (kind !== 'regular' && at >= 0) {
          this.patchPage(document, at, (p) => ({ ...p, scan: kind }));
        }
      });
      const scanPages = scans
        .map((page) => document.pages.indexOf(page))
        .filter((index) => index >= 0)
        .sort((a, b) => a - b);
      const checked = start + PAGE_KIND_BATCH >= all.length;
      const known = this.store.getState().documents[document.id]?.ocrAuto;
      // 普通页面多的文档，一批里没有扫描页就不必每批都改 store
      if (checked || !known || known.scanPages.length !== scanPages.length) {
        this.store.getState().setOcrScanPages(document.id, scanPages, checked);
      }
    }
  }

  /**
   * 旋转这几页（见 {@link EditorHost.rotatePages}）。和别的修改一样排进这份文档的队列；`doc.changed`
   * 带着 `pagesChanged` 到了，这几页的尺寸、旋转和对象重新取（见 {@link onDocumentChanged}）。
   */
  rotatePages(documentId: string, pages: readonly number[], angle: number): Promise<void> {
    const document = this.documents.get(documentId);
    const indices = [...new Set(pages)].filter((index) => document?.pages[index]);
    if (!document || indices.length === 0 || angle % 90 !== 0 || angle % 360 === 0) {
      return Promise.resolve();
    }
    const pageIds = indices.map((index) => document.pages[index]!.pageId);
    return new Promise((done) => {
      this.enqueue(document, indices, async () => {
        try {
          const result = await this.command(document, METHOD.PAGE_ROTATE, (docId, baseVersion) => {
            const params: PageRotateParams = { docId, baseVersion, pageIds, angle };
            return params;
          });
          await this.pagesAt(document, result.version);
        } finally {
          done();
        }
      });
    });
  }

  // ---------- 扫描页转正、纠偏（《交互设计》5.6） ----------
  // 点的时候记下页本身和当时看到的识别结果，轮到做时两样都对得上才做：页挪了位置照样对得上，删了、改过、重新识别过、
  // 引擎重启过的不做。

  /** 见 {@link EditorHost.turnPages} */
  turnPages(documentId: string, pages: readonly number[]): Promise<void> {
    const document = this.documents.get(documentId);
    if (!document) return Promise.resolve();
    const targets = this.idlePages(document, pages).flatMap((page): TiltTarget[] => {
      const result = this.freshOcr(document, page);
      return result?.turn === undefined ? [] : [{ page, result, angle: result.turn }];
    });
    if (targets.length === 0) return Promise.resolve();
    return this.tiltStep(
      document,
      targets.map(({ page }) => page),
      async () => {
        const current = targets.filter(
          ({ page, result }) => this.freshOcr(document, page) === result,
        );
        if (current.length === 0) {
          this.say(t.tilt.turnChanged, 'warning');
          return;
        }
        // 角度一样的几页一起转；角度不一样的分几次，各是一步撤销
        const angles = [...new Set(current.map(({ angle }) => angle))];
        for (const angle of angles) {
          // 中途关掉了：剩下的不用做
          if (this.documents.get(document.id) !== document) return;
          const group = current.filter((target) => target.angle === angle).map(({ page }) => page);
          const pageIds = group.map((page) => page.pageId);
          const result = await this.command(document, METHOD.PAGE_ROTATE, (docId, baseVersion) => {
            const params: PageRotateParams = { docId, baseVersion, pageIds, angle };
            return params;
          });
          await this.pagesAt(document, result.version);
          await this.afterTilt(document, result.version, group);
        }
        if (angles.length > 1) this.say(format(t.tilt.turnSteps, { n: angles.length }));
      },
    );
  }

  /** 见 {@link EditorHost.deskewPages} */
  async deskewPages(documentId: string, pages: readonly number[]): Promise<void> {
    const document = this.documents.get(documentId);
    if (!document) return;
    if (this.missingMethods.has(METHOD.PAGE_DESKEW)) {
      this.say(t.tilt.unavailable, 'warning');
      return;
    }
    const chosen = this.idlePages(document, pages);
    if (chosen.length === 0) return;
    for (const page of chosen) document.tilting.add(page);
    try {
      const targets = await this.recognizeToDeskew(document, chosen);
      if (!targets) return;
      const skewed = targets.filter(({ angle }) => angle !== 0);
      const straight = this.indicesOf(
        document,
        targets.filter(({ angle }) => angle === 0).map(({ page }) => page),
      );
      const straightNote =
        straight.length > 0 ? format(t.tilt.notSkewed, { pages: pageList(straight) }) : null;
      if (skewed.length === 0) {
        if (straightNote) this.say(straightNote);
        return;
      }
      await this.tiltStep(
        document,
        skewed.map(({ page }) => page),
        () => this.deskewNow(document, skewed, straightNote),
      );
    } finally {
      for (const page of chosen) document.tilting.delete(page);
    }
  }

  /**
   * 纠偏要先认出歪了多少：没识别过、上次没识别出来、识别之后改过的页先识别（正在识别、排着队的等它识别完）。返回每页
   * 要转的角度（歪的相反数，没歪是 0）。有一页拿不到结果就一页也不纠偏，状态栏说是哪一页、为什么，返回 null。
   */
  private async recognizeToDeskew(
    document: EngineDocument,
    pages: readonly EnginePage[],
  ): Promise<TiltTarget[] | null> {
    const unread = pages.filter((page) => !this.freshOcr(document, page));
    if (unread.length > 0) {
      const [first, ...more] = this.indicesOf(document, unread);
      this.say(
        first !== undefined && more.length === 0
          ? format(t.tilt.recognizing, { page: first + 1 })
          : format(t.tilt.recognizingMany, { n: unread.length }),
      );
      const language = this.store.getState().ocrLanguage;
      await Promise.all(unread.map((page) => this.recognizeFor(document, page, language)));
    }
    // 识别期间关掉了：什么也不说
    if (this.documents.get(document.id) !== document) return null;
    const targets: TiltTarget[] = [];
    for (const page of pages) {
      const result = this.freshOcr(document, page);
      if (!result) {
        const index = document.pages.indexOf(page);
        const state = this.store.getState().documents[document.id]?.ocr?.[index];
        this.say(
          state?.status === 'failed'
            ? format(t.tilt.recognizeFailed, { page: index + 1, reason: state.message })
            : t.tilt.changed,
          'warning',
        );
        return null;
      }
      targets.push({ page, result, angle: result.skew === undefined ? 0 : -result.skew });
    }
    return targets;
  }

  /** 队列里轮到纠偏这一步：几页一起发 `page.deskew`（一步撤销） */
  private async deskewNow(
    document: EngineDocument,
    targets: readonly TiltTarget[],
    straightNote: string | null,
  ): Promise<void> {
    if (targets.some(({ page, result }) => this.freshOcr(document, page) !== result)) {
      this.say(t.tilt.changed, 'warning');
      return;
    }
    let result: EditResult;
    try {
      result = await this.command(document, METHOD.PAGE_DESKEW, (docId, baseVersion) => {
        const params: PageDeskewParams = {
          docId,
          baseVersion,
          pages: targets.map(({ page, angle }) => ({ pageId: page.pageId, angle })),
        };
        return params;
      });
    } catch (error) {
      if (!isUnknownMethod(error, METHOD.PAGE_DESKEW)) throw error;
      this.missingMethods.add(METHOD.PAGE_DESKEW);
      this.say(t.tilt.unavailable, 'warning');
      return;
    }
    const pages = targets.map(({ page }) => page);
    const [first, ...more] = this.indicesOf(document, pages);
    await this.afterTilt(document, result.version, pages);
    const done =
      first !== undefined && more.length === 0
        ? format(t.tilt.done, { page: first + 1 })
        : format(t.tilt.doneMany, { n: pages.length });
    this.say(
      straightNote ? format(t.tilt.doneAndStraight, { done, straight: straightNote }) : done,
    );
  }

  /**
   * 转正、纠偏的那一步排进这份文档的队列。做完之前这几页不接同样的请求；按权限拒绝时弹密码框，失败了在状态栏说原因。
   */
  private tiltStep(
    document: EngineDocument,
    pages: readonly EnginePage[],
    task: () => Promise<void>,
  ): Promise<void> {
    for (const page of pages) document.tilting.add(page);
    const run = this.explicitly(document, async () => {
      // 排队期间关掉了：什么也不做
      if (this.documents.get(document.id) === document) await task();
    });
    return new Promise((done) => {
      this.enqueue(
        document,
        this.indicesOf(document, pages),
        () =>
          run().finally(() => {
            for (const page of pages) document.tilting.delete(page);
            done();
          }),
        { failed: (message) => this.say(message, 'warning') },
      );
    });
  }

  /** 转正、纠偏做完：等 `doc.changed` 处理完，这几页旧的识别结果作废、重新识别 */
  private async afterTilt(
    document: EngineDocument,
    version: number,
    pages: readonly EnginePage[],
  ): Promise<void> {
    for (const page of pages) document.tilted.add(page);
    await this.changedAt(document, version);
    this.recognizeAgain(document, pages);
  }

  /**
   * 撤销、重做、在历史记录里跳：转正、纠偏过的页画面变了的话重新识别（撤销掉了的，提示照样出来）。识别缓存里有的
   * 直接拿到。
   */
  private async thenReread(
    document: EngineDocument,
    step: () => Promise<EditResult>,
  ): Promise<void> {
    if (document.tilted.size === 0) {
      await step();
      return;
    }
    const repainted = new Set<EnginePage>();
    document.repaintWatch = repainted;
    try {
      const before = document.version;
      const { version } = await step();
      // 原地没动的（跳到现在这一步）引擎不发 `doc.changed`，不用等
      if (version > before) await this.changedAt(document, version);
    } finally {
      document.repaintWatch = null;
    }
    this.recognizeAgain(
      document,
      [...repainted].filter((page) => document.tilted.has(page)),
    );
  }

  /** 这几页原来的识别结果作废，重新识别。没识别过的不用。 */
  private recognizeAgain(document: EngineDocument, pages: readonly EnginePage[]): void {
    if (this.documents.get(document.id) !== document) return;
    for (const page of pages) {
      const index = document.pages.indexOf(page);
      const state = this.store.getState().documents[document.id]?.ocr?.[index];
      if (!state) continue;
      this.store
        .getState()
        .setOcrPage(document.id, index, { status: 'running', language: state.language });
      // 排着队还没发出去的，发的时候识别的就是现在的样子
      if (!this.ocrRequests.some((job) => job.document === document && job.page === page)) {
        this.ocrRequests.push({ document, page, language: state.language });
      }
    }
    this.pumpOcr();
  }

  /** 识别这一页，等它识别完；已经排着队、正在识别的搭它的车 */
  private recognizeFor(
    document: EngineDocument,
    page: EnginePage,
    language: OcrLanguage,
  ): Promise<void> {
    const index = document.pages.indexOf(page);
    if (index < 0) return Promise.resolve();
    if (this.ocrCurrent !== page && !this.ocrRequests.some((job) => job.page === page)) {
      // 状态停在“正在识别”、其实没有任务了（引擎重启丢了的）也重新识别
      this.store.getState().setOcrPage(document.id, index, null);
      return this.recognizePage(document.id, index, language);
    }
    return new Promise((resolve) => {
      this.ocrWaiters.set(page, [...(this.ocrWaiters.get(page) ?? []), resolve]);
    });
  }

  /** 这一页现在可以照着做的识别结果：识别完了、之后没改过 */
  private freshOcr(document: EngineDocument, page: EnginePage): FreshOcr | null {
    const index = document.pages.indexOf(page);
    const state = this.store.getState().documents[document.id]?.ocr?.[index];
    return state?.status === 'done' && !state.stale ? state : null;
  }

  /** 这几个页序号上的页本身（去掉重复的、不存在的、正在转正或纠偏的），按页序 */
  private idlePages(document: EngineDocument, pages: readonly number[]): EnginePage[] {
    return [...new Set(pages)]
      .sort((a, b) => a - b)
      .flatMap((index) => {
        const page = document.pages[index];
        return page && !document.tilting.has(page) ? [page] : [];
      });
  }

  /** 这几页现在在第几页（删掉了的不算） */
  private indicesOf(document: EngineDocument, pages: readonly EnginePage[]): number[] {
    return pages.map((page) => document.pages.indexOf(page)).filter((index) => index >= 0);
  }

  private say(text: string, tone?: StatusTone): void {
    this.store.getState().setStatusMessage(text, tone);
  }

  /** 等第 `version` 版的 `doc.changed` 处理完（它可能比应答晚到）。引擎重启、文档关了也算等到了。 */
  private changedAt(document: EngineDocument, version: number): Promise<void> {
    if (document.changedVersion >= version || this.documents.get(document.id) !== document) {
      return Promise.resolve();
    }
    return new Promise((resolve) => document.changeWaiters.push({ version, resolve }));
  }

  /** 处理到了的不用再等；`all` 时全部放行（引擎重启、文档关了）。 */
  private releaseChangeWaiters(document: EngineDocument, all = false): void {
    const ready = document.changeWaiters.filter(
      (waiter) => all || waiter.version <= document.changedVersion,
    );
    document.changeWaiters = document.changeWaiters.filter((waiter) => !ready.includes(waiter));
    for (const waiter of ready) waiter.resolve();
  }

  /**
   * 删掉这几页（见 {@link EditorHost.deletePages}）。界面上不先删：等 `doc.changed` 带着删过之后的页面列表到了再
   * 照着排（{@link applyPages}），返回的 Promise 那时才完成。不能删掉全部页面。
   */
  deletePages(documentId: string, pages: readonly number[]): Promise<void> {
    const document = this.documents.get(documentId);
    const indices = [...new Set(pages)].filter((index) => document?.pages[index]);
    if (!document || indices.length === 0 || indices.length >= document.pages.length) {
      return Promise.resolve();
    }
    const pageIds = indices.map((index) => document.pages[index]!.pageId);
    return new Promise((done) => {
      const remove = this.explicitly(document, async () => {
        const result = await this.command(document, METHOD.PAGE_DELETE, (docId, baseVersion) => {
          const params: PageDeleteParams = { docId, baseVersion, pageIds };
          return params;
        });
        await this.pagesAt(document, result.version);
      });
      this.enqueue(document, indices, () => remove().finally(done));
    });
  }

  /** 把这几页挪到第 `to` 页（见 {@link EditorHost.movePages}）。和删页一样等新的页面列表到了才完成。 */
  movePages(documentId: string, pages: readonly number[], to: number): Promise<boolean> {
    const document = this.documents.get(documentId);
    const indices = [...new Set(pages)].filter((index) => document?.pages[index]);
    if (
      !document ||
      indices.length === 0 ||
      to < 0 ||
      to > document.pages.length - indices.length
    ) {
      return Promise.resolve(false);
    }
    const pageIds = indices.map((index) => document.pages[index]!.pageId);
    return new Promise((done) => {
      let moved = false;
      this.enqueue(document, indices, async () => {
        try {
          let base = -1;
          const result = await this.command(document, METHOD.PAGE_MOVE, (docId, baseVersion) => {
            base = baseVersion;
            const params: PageMoveParams = { docId, baseVersion, pageIds, to };
            return params;
          });
          // 位置没变时引擎什么也不做，版本号不变
          if (result.version === base) return;
          await this.pagesAt(document, result.version);
          // 引擎重启、文档关了也会放行，那时没挪成
          moved =
            this.documents.get(document.id) === document && document.pagesVersion >= result.version;
        } finally {
          done(moved);
        }
      });
    });
  }

  /** 取消裁剪（见 {@link EditorHost.resetCropBox}）。和删页一样等新的页面列表到了才完成。 */
  resetCropBox(documentId: string, pages: readonly number[]): Promise<boolean> {
    const document = this.documents.get(documentId);
    const indices = [...new Set(pages)].filter((index) => document?.pages[index]);
    if (!document || indices.length === 0) return Promise.resolve(false);
    const chosen = indices.map((index) => document.pages[index]!);
    return new Promise((done) => {
      let changed = false;
      this.enqueue(document, indices, async () => {
        try {
          changed = await this.setCropBox(document, chosen, null);
        } finally {
          done(changed);
        }
      });
    });
  }

  /**
   * 裁剪一页（画布上的裁剪工具，见 {@link DocumentEditor.cropPage}）：`rect` 是用户画框时这一页的页面坐标，按那时
   * 的显示矩阵换成 PDF 用户空间发给引擎。页面不先改，`doc.changed` 带着新的显示尺寸到了再照着排。
   */
  private cropPage(document: EngineDocument, index: number, rect: Rect): void {
    const page = document.pages[index];
    if (!page) return;
    const shown = page.display;
    this.enqueue(document, [index], async () => {
      const display = shown ?? (await this.displayOf(document, page));
      const back = display && invertMatrix(display);
      if (!back) return;
      const p = applyMatrix(back, rect.x, rect.y);
      const q = applyMatrix(back, rect.x + rect.width, rect.y + rect.height);
      const box: [number, number, number, number] = [
        Math.min(p.x, q.x),
        Math.min(p.y, q.y),
        Math.max(p.x, q.x),
        Math.max(p.y, q.y),
      ];
      await this.setCropBox(document, [page], box);
    });
  }

  /** 这一页现在的显示矩阵：取过就用取过的，没取过（或者页面刚变过）问引擎。文档关了、引擎重启了时为 null。 */
  private async displayOf(document: EngineDocument, page: EnginePage): Promise<Matrix | null> {
    const docId = document.docId;
    if (docId === null) return null;
    const params: DocSnapshotParams = { docId, pageIds: [page.pageId] };
    const info = (await this.transport.request<DocSnapshot>(METHOD.DOC_SNAPSHOT, params)).pages[0];
    if (!info?.cropBox || info.rotate === undefined || info.rotate === null) return null;
    return displayMatrix({ cropBox: info.cropBox, rotate: info.rotate });
  }

  /**
   * 发 `page.setCropBox`，等新的页面列表到了。返回可见区域变了没有：和现在一样时引擎什么也不做，版本号不变；
   * 引擎重启、文档关了也算没变。
   */
  private async setCropBox(
    document: EngineDocument,
    pages: readonly EnginePage[],
    rect: [number, number, number, number] | null,
  ): Promise<boolean> {
    const pageIds = pages.map((page) => page.pageId);
    let base = -1;
    const result = await this.command(document, METHOD.PAGE_SET_CROP_BOX, (docId, baseVersion) => {
      base = baseVersion;
      const params: PageSetCropBoxParams = { docId, baseVersion, pageIds, rect };
      return params;
    });
    if (result.version === base) {
      if (rect === null) {
        this.markUncropped(document, pageIds);
        this.store.getState().setStatusMessage(t.host.notCropped);
      }
      return false;
    }
    await this.pagesAt(document, result.version);
    const done =
      this.documents.get(document.id) === document && document.pagesVersion >= result.version;
    if (done && rect === null) this.markUncropped(document, pageIds);
    return done;
  }

  /** 这几页现在没有裁剪：记进快照，选项栏的“取消裁剪”在这些页上灰着。页面以后再变时去掉。 */
  private markUncropped(document: EngineDocument, pageIds: readonly number[]): void {
    if (this.documents.get(document.id) !== document) return;
    const wanted = new Set(pageIds);
    this.mutate(document, (snapshot) => ({
      ...snapshot,
      pages: snapshot.pages.map((page) => {
        const pageId = document.pages[page.index]?.pageId;
        return pageId !== undefined && wanted.has(pageId) ? { ...page, uncropped: true } : page;
      }),
    }));
  }

  /** 插入一页空白页（见 {@link EditorHost.insertBlankPage}）。和删页一样等新的页面列表到了才完成。 */
  insertBlankPage(documentId: string, at: number, width: number, height: number): Promise<boolean> {
    const document = this.documents.get(documentId);
    if (!document || at < 0 || at > document.pages.length) return Promise.resolve(false);
    return new Promise((done) => {
      let inserted = false;
      this.enqueue(document, [], async () => {
        try {
          const result = await this.command(document, METHOD.PAGE_INSERT, (docId, baseVersion) => {
            const params: PageInsertParams = {
              docId,
              baseVersion,
              at,
              source: { blank: { width, height } },
            };
            return params;
          });
          await this.pagesAt(document, result.version);
          inserted =
            this.documents.get(document.id) === document && document.pagesVersion >= result.version;
        } finally {
          done(inserted);
        }
      });
    });
  }

  /**
   * 从文件插入页面：排在这份文档的修改命令后面（对话框开着时别的修改等着），主进程弹对话框、让引擎插入，等新的
   * 页面列表到了才完成。用户取消、失败时得到 false；失败照常提示，碰上引擎重启也说一声没有做成（文件已经选了，
   * 只看见“引擎重启”的提示不知道要再来一次）。
   */
  private insertFromFile(
    documentId: string,
    at: number,
    pick: NonNullable<EngineSessionOptions['insertPagesFromFile']>,
  ): Promise<boolean> {
    const document = this.documents.get(documentId);
    if (!document || at < 0 || at > document.pages.length) return Promise.resolve(false);
    return new Promise((done) => {
      let inserted = false;
      this.enqueue(document, [], async () => {
        try {
          const docId = document.docId;
          if (docId === null) {
            this.notify('error', t.host.insertRestarted);
            return;
          }
          const result = await pick(docId, document.version, at);
          if (!result) return;
          document.version = Math.max(document.version, result.version);
          await this.pagesAt(document, result.version);
          inserted =
            this.documents.get(document.id) === document && document.pagesVersion >= result.version;
        } catch (error) {
          if (!isEngineRestarted(error)) throw error;
          this.notify('error', t.host.insertRestarted);
        } finally {
          done(inserted);
        }
      });
    });
  }

  /**
   * 提取页面：排在这份文档的修改命令后面（存的是改完的样子），主进程弹对话框、让引擎存成新文件。成功了状态栏
   * 说一声，失败（包括碰上引擎重启）弹提示；用户取消、失败时得到 false。
   */
  /**
   * 排在这份文档已经提交的修改后面问引擎，问的是改完的样子（批量生成的模板、拆分和打印的页面）。文档不在了、
   * 引擎正在重启时以 `unavailable` 拒绝。
   */
  private afterEdits<T>(
    documentId: string,
    ask: (docId: number) => Promise<T>,
    unavailable: string = t.batch.unavailable,
  ): Promise<T> {
    const document = this.documents.get(documentId);
    if (!document) return Promise.reject(new Error(unavailable));
    return new Promise<T>((resolve, reject) => {
      document.queue = document.queue.then(async () => {
        try {
          if (document.docId === null) throw new Error(unavailable);
          resolve(await ask(document.docId));
        } catch (error) {
          reject(error);
        }
      });
    });
  }

  /**
   * 用权限密码解开限制（见 {@link EditorHost.unlockDocument}）。核对期间引擎重启过的话不动界面：重启之后主进程按记下
   * 的密码补开，限制跟着 `engine.restored` 换。
   */
  private async unlock(
    documentId: string,
    password: string,
    unlockDocument: NonNullable<EngineSessionOptions['unlockDocument']>,
  ): Promise<void> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.host.cannotEdit);
    const { docId } = document;
    if (docId === null) throw new Error(t.imageEdit.engineRestarting);
    const info = await unlockDocument(docId, password);
    if (this.documents.get(documentId) !== document || document.docId !== docId) return;
    this.store.getState().setProtection(documentId, info);
  }

  private checkBatch(documentId: string, params?: BatchParams): Promise<BatchCheckResult> {
    return this.afterEdits(documentId, (docId) =>
      this.transport.request<BatchCheckResult>(METHOD.BATCH_CHECK, { docId, ...params }),
    );
  }

  private async startBatch(
    documentId: string,
    params: BatchParams,
    start: NonNullable<EngineSessionOptions['startBatch']>,
  ): Promise<void> {
    const jobId = await this.afterEdits(documentId, (docId) =>
      start(docId, params.total, params.start, params.step),
    ).catch((error: unknown) => this.rethrowRefused(documentId, error));
    this.track(jobId, 'batchSerial', params.total);
  }

  /**
   * 这几页（从 0 数）的 pageId，按用户选的时候的页序取（和提取页面一样）：排在后面的修改挪了页也还是这几页。
   * 有一页没有时是 null。
   */
  private pageIdsOf(documentId: string, pages: readonly number[]): number[] | null {
    const document = this.documents.get(documentId);
    const ids = pages.map((page) => document?.pages[page]?.pageId);
    return ids.length > 0 && ids.every((id) => id !== undefined) ? (ids as number[]) : null;
  }

  private detectGrid(documentId: string, page: number): Promise<SplitGuess | null> {
    const [pageId] = this.pageIdsOf(documentId, [page]) ?? [];
    if (pageId === undefined) return Promise.reject(new Error(t.split.unavailable));
    return this.afterEdits(documentId, async (docId) => {
      const params: SplitDetectParams = { docId, pageId };
      const result = await this.transport.request<SplitDetectResult>(METHOD.SPLIT_DETECT, params);
      return result.grid;
    });
  }

  private async startSplit(
    documentId: string,
    pages: readonly number[],
    grid: SplitGrid,
    start: NonNullable<EngineSessionOptions['startSplit']>,
  ): Promise<void> {
    const pageIds = this.pageIdsOf(documentId, pages);
    if (!pageIds) throw new Error(t.split.unavailable);
    const jobId = await this.afterEdits(documentId, (docId) =>
      start({
        docId,
        pageIds,
        cols: grid.cols,
        rows: grid.rows,
        margins: grid.margins,
        labelSize: grid.labelSize ? [grid.labelSize[0], grid.labelSize[1]] : null,
      }),
    ).catch((error: unknown) => this.rethrowRefused(documentId, error));
    this.track(jobId, 'splitGrid', pageIds.length * grid.cols * grid.rows);
  }

  /**
   * 这份文档里隐藏着的对象（引擎里的编号）：打印预览、条码检查、打印、吸管都当它们不在（《交互设计》2.3）。没有
   * 隐藏的就不带这个字段。请求发给引擎的那一刻才读：排在前面的修改做完了，记录是最新的；引擎重启过的话记录已经清掉，
   * 旧编号不会发给新引擎。记录里撤销掉、删掉了的编号引擎当没有。
   */
  private hiddenParam(documentId: string): { hidden?: number[] } {
    const hidden = engineIds(this.store.getState().documents[documentId]?.hidden ?? []);
    return hidden.length > 0 ? { hidden } : {};
  }

  /**
   * 第 `page` 页（从 0 数）按 `settings` 排在纸上的预览。页序号马上换成 pageId，问的时候排在这份文档已经提交的
   * 修改后面。预览不是修改，不动版本号。
   */
  private previewPrint(
    documentId: string,
    page: number,
    settings: PrintSettings,
    width: number,
    preview: NonNullable<EngineSessionOptions['printPreview']>,
  ): Promise<PrintPreview> {
    return this.askAgainAfterRestart(documentId, () => {
      const [pageId] = this.pageIdsOf(documentId, [page]) ?? [];
      if (pageId === undefined) return Promise.reject(new Error(t.print.unavailable));
      return this.afterEdits(
        documentId,
        (docId) => preview({ docId, pageId, settings, width, ...this.hiddenParam(documentId) }),
        t.print.unavailable,
      );
    });
  }

  /**
   * 只读的询问（打印预览、打印前的条码检查）碰上引擎重启时，等文档重新载入了再问一次，免得对话框停在错误上。
   * `ask` 里现取页编号：重启后编号是新的。文档没载回来（关掉了、引擎起不来）时照常报错。
   */
  private async askAgainAfterRestart<T>(documentId: string, ask: () => Promise<T>): Promise<T> {
    const document = this.documents.get(documentId);
    const restores = document?.restores;
    try {
      return await ask();
    } catch (error) {
      if (!document) throw error;
      const restored = document.restores !== restores;
      if (!restored && document.docId !== null && !isEngineRestarted(error)) throw error;
      if (!restored) await this.pagesAt(document, Infinity);
      return ask();
    }
  }

  /**
   * 第 `page` 页（从 0 数）按 `settings` 打出来之后条码扫不扫得出（`settings` 是 null 时按“还没选打印机”查）。
   * 页序号马上换成 pageId，问的时候排在这份文档已经提交的修改后面。检查不是修改，不动版本号。
   */
  private checkPrintPage(
    documentId: string,
    page: number,
    settings: PrintSettings | null,
    check: NonNullable<EngineSessionOptions['printCheck']>,
  ): Promise<PrintCheck> {
    return this.askAgainAfterRestart(documentId, () => {
      const [pageId] = this.pageIdsOf(documentId, [page]) ?? [];
      if (pageId === undefined) return Promise.reject(new Error(t.print.unavailable));
      return this.askCheck(documentId, pageId, settings, check);
    });
  }

  private askCheck(
    documentId: string,
    pageId: number,
    settings: PrintSettings | null,
    check: NonNullable<EngineSessionOptions['printCheck']>,
  ): Promise<PrintCheck> {
    return this.afterEdits(
      documentId,
      (docId) => check({ docId, pageId, settings, ...this.hiddenParam(documentId) }),
      t.print.unavailable,
    );
  }

  /**
   * 按网格拆分完成、新文档打开之后自动查一遍条码（《交互设计》6.6）：每页都按“还没选打印机”的条件查（`settings`
   * 给 null）。新文档超过 {@link AUTO_CHECK_MAX_PAGES} 页不查，打印时再查。状态栏上说进度和结果，有问题时通知外壳
   * 弹结果对话框。检查期间这份文档被关掉、用户又开始了别的任务、引擎重启时悄悄停下来，不弹任何东西。检查在后台
   * 一页一页地问引擎，页和页之间编辑可以插进来（引擎同一时间只做一件事，A4 的一页要零点几秒，编辑最多等当前这一页查完）。
   * 查的是打开那一刻的各页（按 pageId），页面后来挪了位置也还是这几页。
   */
  private checkAfterSplit(info: DocInfo): void {
    const check = this.options.printCheck;
    const document = this.find(info.docId);
    const n = info.pageCount;
    const status = (text: string) => this.store.getState().setStatusMessage(text);
    if (!check || !document || this.disposed) {
      status(format(t.split.done, { n }));
      return;
    }
    if (document.pages.length > AUTO_CHECK_MAX_PAGES) {
      status(format(t.split.doneTooMany, { n }));
      return;
    }
    // 刚拆完就又开始了别的任务：不查了
    if (this.store.getState().runningJob !== null) {
      status(format(t.split.done, { n }));
      return;
    }
    this.stopAutoCheck();
    const pageIds = document.pages.map((page) => page.pageId);
    status(format(t.split.doneChecking, { n, done: 0, total: pageIds.length }));
    const run = startBarcodeCheck(
      pageIds,
      (pageId) => this.askCheck(document.id, pageId, null, check),
      (progress) => {
        if (this.autoCheck?.run !== run) return;
        if (progress.done < progress.total) {
          status(format(t.split.doneChecking, { n, done: progress.done, total: progress.total }));
          return;
        }
        this.autoCheck = null;
        this.reportSplitCheck(document, n, progress.results);
      },
    );
    this.autoCheck = { documentId: document.id, run };
  }

  /** 拆分之后的检查做完了：状态栏说结果，有问题的话通知外壳。结果里的页是 pageId，换成现在的页序。 */
  private reportSplitCheck(
    document: EngineDocument,
    n: number,
    results: readonly PageCheck[],
  ): void {
    const status = (text: string, tone?: StatusTone) =>
      this.store.getState().setStatusMessage(text, tone);
    const now = results.flatMap((result): PageCheck[] => {
      const page = document.pages.findIndex((entry) => entry.pageId === result.page);
      return page < 0 ? [] : [{ ...result, page }];
    });
    const summary = summarizeChecks(now);
    if (summary.issues.length > 0) {
      // 查出问题：状态栏上这一句用“要注意”的色调，不是表示成功的绿色
      status(format(t.split.doneIssues, { n, issues: describeIssues(summary) }), 'warning');
      for (const listener of this.issueListeners) listener({ documentId: document.id, summary });
    } else if (summary.barcodes === 0) {
      status(format(t.split.doneNoBarcodes, { n }));
    } else {
      status(format(t.split.donePassed, { n, count: summary.barcodes }));
    }
  }

  private stopAutoCheck(): void {
    this.autoCheck?.run.stop();
    this.autoCheck = null;
  }

  /**
   * 打印这几页（页序号从 0 数，按打印的先后，可以重复）：页序号马上换成 pageId，排在已经提交的修改后面让主进程
   * 写快照、起任务进程（打印的是改完的样子，打印期间编辑照常）。开始了状态栏显示进度（总数先按页数记，引擎
   * 报了份数之后换成它报的）；打印到文件的打印机用户取消了存到哪里时得到 false。
   */
  private async startPrint(
    documentId: string,
    pages: readonly number[],
    settings: PrintSettings,
    start: NonNullable<EngineSessionOptions['startPrint']>,
  ): Promise<boolean> {
    const pageIds = this.pageIdsOf(documentId, pages);
    if (!pageIds) throw new Error(t.print.unavailable);
    const jobId = await this.afterEdits(
      documentId,
      (docId) => start({ docId, pageIds, settings, ...this.hiddenParam(documentId) }),
      t.print.unavailable,
    ).catch((error: unknown) => this.rethrowRefused(documentId, error));
    if (jobId === null) return false;
    this.track(jobId, 'print', pageIds.length);
    return true;
  }

  /**
   * 导出为图片：页序号马上换成 pageId、对象换成引擎编号，文件名里的页号照用户看到的页序；排在已经提交的修改后面
   * 让主进程问存到哪里、起任务进程（导出的是改完的样子，导出期间编辑照常），隐藏的对象到那一刻才读。开始了状态栏
   * 显示进度；用户在选位置那一步取消了得到 null。
   */
  private async startExport(
    documentId: string,
    request: ExportImagesRequest,
    start: NonNullable<EngineSessionOptions['exportImages']>,
  ): Promise<ExportImagesStarted | null> {
    const pageIds = this.pageIdsOf(documentId, request.pages);
    const only = request.only ? engineIds(request.only) : undefined;
    // 只导出选中的对象时一个也认不出来的话不能发出去：`only` 是空的会被当成导出整页
    if (!pageIds || (only && only.length === 0)) throw new Error(t.exportImages.unavailable);
    const started = await this.afterEdits(
      documentId,
      (docId) =>
        start({
          docId,
          pageIds,
          pageNumbers: request.pages.map((page) => page + 1),
          ...this.hiddenParam(documentId),
          ...(only ? { only } : {}),
          format: request.format,
          dpi: request.dpi,
          quality: request.quality,
          backdrop: request.backdrop,
        }),
      t.exportImages.unavailable,
    ).catch((error: unknown) => this.rethrowRefused(documentId, error));
    if (started) this.track(started.jobId, 'exportImages', started.files);
    return started;
  }

  /**
   * 导出原图：对象换成引擎编号，等调用时已经排着的修改都有了结果（导出的是改完的样子），再请主进程弹“另存为”、让
   * 引擎写出去。只读，和 `readImageCrop` 一样不排进修改的队列，弹着对话框时不挡着后面的修改；这期间图被换掉、删掉了
   * 由引擎说。
   */
  private async startOriginalExport(
    documentId: string,
    id: string,
    start: NonNullable<EngineSessionOptions['exportOriginal']>,
  ): Promise<OriginalExported | null> {
    const document = this.documents.get(documentId);
    const [target] = engineIds([id]);
    if (!document || target === undefined) throw new Error(t.exportOriginal.unavailable);
    await document.queue;
    // 等的时候文档关掉了
    if (this.documents.get(documentId) !== document) {
      throw new Error(t.exportOriginal.unavailable);
    }
    const docId = document.docId;
    if (docId === null) throw new Error(t.imageEdit.engineRestarting);
    return start({ docId, id: target }).catch((error: unknown) =>
      this.rethrowRefused(documentId, error),
    );
  }

  /**
   * 优化保存：排在已经提交的修改后面，让主进程问存到哪里；用户选好了和另存为一样先把识别文字层写好
   * （`writeOcrLayersOnSave`），再起任务进程。存出去的是另一份文件，除了文字层，开着的文档不动。开始了状态栏显示
   * 进度（总数先按页数记）。开始不了时弹提示；不会拒绝。
   */
  private startOptimize(
    documentId: string,
    start: NonNullable<EngineSessionOptions['optimizeSave']>,
  ): Promise<boolean> {
    const document = this.documents.get(documentId);
    if (!document) return Promise.resolve(false);
    return new Promise<boolean>((resolve) => {
      let started = false;
      this.enqueue(document, [], async () => {
        try {
          const docId = document.docId;
          if (docId === null) throw new Error(t.optimize.unavailable);
          const unsaved = this.store.getState().documents[documentId]?.snapshot.dirty === true;
          // 和另存为一样：用户选好了地方才写文字层，取消了就什么都不改
          let layers = 0;
          let skipped: string | null = null;
          const job = await start(docId, async () => {
            ({ layers, skipped } = await this.writeOcrLayersOnSave(document));
          });
          // 用户在选位置那一步取消了
          if (!job) return;
          started = true;
          const changed = unsaved || document.version > 0;
          const written = { documentId, changed, layers, skipped };
          this.trackOptimize(job, written, document.pages.length);
        } catch (error) {
          this.notify('error', optimizeFailure(error));
        } finally {
          resolve(started);
        }
      });
    });
  }

  /**
   * 优化保存的任务起来了：记下做完时要说的话，状态栏显示进度。任务在命令返回之前就做完了的话这就说（取消、失败
   * 已经由事件说过了）。
   */
  private trackOptimize(
    job: OptimizeStarted,
    written: Omit<Optimization, 'name'>,
    pages: number,
  ): void {
    const optimization = { name: job.name, ...written };
    const ended = this.finishedJobs.get(job.jobId);
    if (!ended) this.optimizations.set(job.jobId, optimization);
    else if (ended.kind === 'done') this.reportOptimized(optimization, ended.optimized);
    this.track(job.jobId, 'optimize', pages);
  }

  /**
   * 优化保存做完了：状态栏说存成了什么、多大、比原来小了没有。自检没过、存的是没优化的那一份时，有页的识别文字层
   * 没写进去时，用“要注意”的色调。
   */
  private reportOptimized(
    { documentId, changed, name, layers, skipped }: Optimization,
    outcome: OptimizeOutcome | undefined,
  ): void {
    let text: string;
    if (!outcome) {
      // 主进程总是带着结果；万一没有，只说存好了
      text = format(t.host.saved, { name });
    } else if (outcome.after < outcome.before) {
      const size = formatSize(outcome.after);
      text = format(t.optimize.done, { name, size, before: formatSize(outcome.before) });
    } else {
      text = format(t.optimize.doneNotSmaller, { name, size: formatSize(outcome.after) });
    }
    if (layers > 0) text += format(t.optimize.layers, { n: layers });
    const fallback = outcome?.fallback === true;
    if (fallback) text += t.optimize.fallback;
    if (skipped !== null) text = format(t.host.savedLayersSkipped, { saved: text, skipped });
    const document = this.documents.get(documentId);
    if (document) text = this.withTaggedNote(document, text, changed);
    const warning = fallback || skipped !== null;
    this.store.getState().setStatusMessage(text, warning ? 'warning' : undefined);
  }

  /**
   * 打一张打印校准页：主进程请引擎按纸张做一页、起任务进程，返回任务编号（打印到文件的打印机用户取消了存到哪里
   * 时得到 null）。打的不是打开的文档，不用排在修改后面。进度和别的打印一样记在 `runningJob` 里；做完状态栏说
   * “校准页已送到打印机”（打到文件的说“已保存”）。任务怎么结束的经返回的 `finished` 告诉打印对话框。
   */
  private async calibrate(
    settings: PrintSettings,
    { toFile, watching }: CalibrationOptions,
    start: NonNullable<EngineSessionOptions['calibratePrint']>,
  ): Promise<CalibrationRun | null> {
    const jobId = await start({ settings });
    if (jobId === null) return null;
    const finished = new Promise<boolean>((resolve, reject) => {
      const settle = (end: JobEnd) => {
        if (end.kind === 'failed') {
          reject(new Error(end.message));
          return;
        }
        if (end.kind === 'done') {
          // 打到文件的：名字照实际写出来的说（用户可能另起了名字）
          const message = toFile
            ? format(t.host.saved, { name: end.file ?? t.print.calibration.fileName })
            : t.print.calibration.sent;
          this.store.getState().setStatusMessage(message);
        }
        resolve(end.kind === 'done');
      };
      // 任务在命令返回之前就结束了：结果已经记下
      const ended = this.finishedJobs.get(jobId);
      if (ended) settle(ended);
      else this.calibrations.set(jobId, { watching, settle });
    });
    this.track(jobId, 'print', 1);
    return { finished, cancel: () => this.cancelJob?.(jobId) };
  }

  /** 任务开始了：状态栏显示进度（任务已经结束了的话不显示）。 */
  private track(jobId: number, kind: JobKind, total: number): void {
    if (!this.finishedJobs.has(jobId)) {
      this.store.getState().setRunningJob({ jobId, kind, done: 0, total });
    }
  }

  private onJobProgress(progress: JobProgress): void {
    const job = this.store.getState().runningJob;
    if (job?.jobId !== progress.jobId) return;
    this.store.getState().setRunningJob({ ...job, done: progress.done, total: progress.total });
  }

  /** 导出、打到文件做完的提示旁边的“打开文件夹”；主进程没有这条路时没有。 */
  private revealAction(jobId: number): StatusAction | undefined {
    const reveal = this.revealExport;
    if (!reveal) return undefined;
    return {
      label: t.exportImages.reveal,
      run: () => {
        reveal(jobId).catch((error: unknown) => {
          const reason = describeError(error);
          this.notify('error', format(t.exportImages.revealFailed, { reason }));
        });
      },
    };
  }

  /** 任务结束了：记下怎么结束的，进度拿掉。是在打的校准页时取出来，由调用的人接着告诉对话框。 */
  private onJobEnded(jobId: number, end: JobEnd): PendingCalibration | undefined {
    this.finishedJobs.set(jobId, end);
    const state = this.store.getState();
    if (state.runningJob?.jobId === jobId) state.setRunningJob(null);
    const calibration = this.calibrations.get(jobId);
    this.calibrations.delete(jobId);
    return calibration;
  }

  private extract(
    documentId: string,
    pages: readonly number[],
    save: NonNullable<EngineSessionOptions['extractPages']>,
  ): Promise<boolean> {
    const document = this.documents.get(documentId);
    const chosen = pages.flatMap((index) => document?.pages[index] ?? []);
    if (!document || chosen.length === 0) return Promise.resolve(false);
    return new Promise((done) => {
      let extracted = false;
      this.enqueue(document, [], async () => {
        try {
          const docId = document.docId;
          if (docId === null) {
            this.notify('error', t.host.extractRestarted);
            return;
          }
          const result = await save(
            docId,
            chosen.map((page) => page.pageId),
          );
          if (!result) return;
          extracted = true;
          this.store
            .getState()
            .setStatusMessage(format(t.host.extracted, { n: chosen.length, name: result.title }));
        } catch (error) {
          if (isPermissionRefusal(error)) {
            this.promptRefused(documentId, error);
            this.store.getState().setStatusMessage(error.message, 'warning');
          } else {
            this.notify(
              'error',
              isEngineRestarted(error)
                ? t.host.extractRestarted
                : format(t.host.extractFailed, { reason: describeError(error) }),
            );
          }
        } finally {
          done(extracted);
        }
      });
    });
  }

  /** 等页面列表排到第 `version` 版（或者更新）。引擎重启、文档关了也算等到了。 */
  private pagesAt(document: EngineDocument, version: number): Promise<void> {
    if (document.pagesVersion >= version || this.documents.get(document.id) !== document) {
      return Promise.resolve();
    }
    return new Promise((resolve) => document.pageWaiters.push({ version, resolve }));
  }

  /** 页面列表排到了的，不用再等了；`all` 时全部放行（引擎重启、文档关了）。 */
  private releasePageWaiters(document: EngineDocument, all = false): void {
    const ready = document.pageWaiters.filter(
      (waiter) => all || waiter.version <= document.pagesVersion,
    );
    document.pageWaiters = document.pageWaiters.filter((waiter) => !ready.includes(waiter));
    for (const waiter of ready) waiter.resolve();
    if (all) this.releaseChangeWaiters(document, true);
  }

  /** 页面面板的缩略图（见 {@link EditorHost.pageThumbnail}）。引擎重启、文档关了、出错都给 null。 */
  async pageThumbnail(
    documentId: string,
    index: number,
    width: number,
    height: number,
  ): Promise<string | null> {
    const document = this.documents.get(documentId);
    const page = document?.pages[index];
    if (!document || !page || document.docId === null) return null;
    const params: RenderThumbnailParams = {
      docId: document.docId,
      pageId: page.pageId,
      width: Math.max(1, Math.min(1024, Math.round(width))),
      height: Math.max(1, Math.min(1024, Math.round(height))),
    };
    try {
      const result = await this.transport.request<RenderThumbnailResult>(
        METHOD.RENDER_THUMBNAIL,
        params,
      );
      return `data:image/png;base64,${result.png}`;
    } catch (error) {
      if (!isEngineRestarted(error)) console.error('render.thumbnail 失败', error);
      return null;
    }
  }

  /**
   * 页面上一块的图像（见 {@link EditorHost.renderRegion}）。`rect` 是页面坐标，按这一页的显示矩阵换成用户空间
   * （和 {@link cropPage} 一样，取对角的两个点再取大小）发给引擎。只读，不排进修改队列：画一块页面和别的修改无关，
   * 引擎自己在空闲时画。引擎的拒绝（太小、太大、分辨率不对）原样抛出，`message` 就是给用户看的话。
   */
  async renderRegion(
    documentId: string,
    index: number,
    rect: Rect,
    dpi: number,
  ): Promise<RegionImage> {
    const document = this.documents.get(documentId);
    const page = document?.pages[index];
    if (!document || !page || document.docId === null) throw new Error(t.host.pageUnavailable);
    const display = page.display ?? (await this.displayOf(document, page));
    const back = display && invertMatrix(display);
    const docId = document.docId;
    if (!back || docId === null) throw new Error(t.host.pageUnavailable);
    const p = applyMatrix(back, rect.x, rect.y);
    const q = applyMatrix(back, rect.x + rect.width, rect.y + rect.height);
    const params: RenderRegionParams = {
      docId,
      pageId: page.pageId,
      rect: [Math.min(p.x, q.x), Math.min(p.y, q.y), Math.max(p.x, q.x), Math.max(p.y, q.y)],
      dpi,
    };
    const result = await this.transport.request<RenderRegionResult>(METHOD.RENDER_REGION, params);
    return {
      dataUrl: `data:image/png;base64,${result.png}`,
      width: result.width,
      height: result.height,
    };
  }

  /**
   * 把这一页识别出的行写成 OCR 文字层（方案 6.2 第 4 步）。行框本来就是页面坐标，原样交给引擎。
   * 和别的修改一样排进这份文档的队列，失败按修改失败提示。修改命令一条一条发，这一步做完的版本号
   * 就是 `baseVersion + 1`，记在页上，`doc.changed` 到了按它认出这一步（见 {@link EnginePage.ocrLayerVersion}）。
   */
  applyOcrLayer(documentId: string, index: number): Promise<void> {
    const document = this.documents.get(documentId);
    const page = document?.pages[index];
    // 记页面本身：排队期间删过页的话，按它现在的页序号找识别结果
    const recognized = () => {
      const at = page && document ? document.pages.indexOf(page) : -1;
      const state = this.store.getState().documents[documentId]?.ocr?.[at];
      return state?.status === 'done' && state.lines.length > 0 ? state : null;
    };
    if (!document || !page || !recognized()) return Promise.resolve();
    return new Promise((resolve) => {
      this.enqueue(
        document,
        [],
        async () => {
          try {
            // 排队期间可能重新识别过：按发出去时的结果写
            const state = recognized();
            if (!state) return;
            await this.command(document, METHOD.OCR_APPLY_LAYER, (docId, baseVersion) => {
              page.ocrLayerVersion = baseVersion + 1;
              const params: OcrApplyLayerParams = {
                docId,
                baseVersion,
                pageId: page.pageId,
                language: state.language,
                lines: ocrLayerLines([state])[0]!,
              };
              return params;
            });
            page.ocrLayerFrom = state;
            if (this.documents.get(documentId) !== document) return;
            this.store.getState().setStatusMessage(format(t.ocr.layerWritten, { n: index + 1 }));
          } finally {
            resolve();
          }
        },
        undefined,
        [index],
      );
    });
  }

  /**
   * 存为模板：排在已经提交的修改后面。存之前照保存那样把认好的识别文字层写进去（`writeOcrLayersOnSave`，一步撤销），
   * 写不成照样存，存好以后提示原因。
   */
  private async storeAsTemplate(
    id: string,
    save: (docId: number) => Promise<HostTemplateEntry>,
  ): Promise<StoredTemplate> {
    const document = this.documents.get(id);
    if (!document) throw new Error(t.templates.documentUnavailable);
    let written = { layers: 0, skipped: null as string | null };
    let failure: string | null = null;
    const task = document.queue.then(async () => {
      const docId = document.docId;
      if (docId === null || this.documents.get(id) !== document) {
        throw new Error(t.templates.documentUnavailable);
      }
      written = await this.writeOcrLayersOnSave(document, (reason) => {
        failure = reason;
      });
      // 写的时候引擎换了的话，手里的编号对不上了
      if (document.docId !== docId) throw new Error(t.templates.documentUnavailable);
      return save(docId);
    });
    document.queue = task.then(
      () => undefined,
      () => undefined,
    );
    const entry = templateEntry(await task);
    if (failure !== null) {
      this.notify('error', format(t.templates.layersFailed, { reason: failure }));
    }
    return {
      ...entry,
      ...(written.layers > 0 ? { writtenLayers: written.layers } : {}),
      ...(written.skipped !== null ? { skippedLayers: written.skipped } : {}),
    };
  }

  onNotice(listener: (notice: HostNotice) => void): () => void {
    this.noticeListeners.add(listener);
    return () => this.noticeListeners.delete(listener);
  }

  onBarcodeIssues(listener: (report: BarcodeIssueReport) => void): () => void {
    this.issueListeners.add(listener);
    return () => this.issueListeners.delete(listener);
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.stopAutoCheck();
    this.unsubscribeEvents();
    this.unsubscribeStore();
    for (const document of this.documents.values()) document.provider.dispose();
    this.documents.clear();
    this.noticeListeners.clear();
    this.issueListeners.clear();
    this.passwordListeners.clear();
    this.passwordRequests.clear();
    void this.listeningPasswords?.then((stop) => stop()).catch(() => undefined);
  }

  // ---------- 打开与关闭 ----------

  /** 把引擎里的一份文档放进 store；已经在了就切过去。 */
  private adopt(info: DocInfo): Promise<void> {
    const known = this.find(info.docId);
    if (known) {
      this.store.getState().activateDocument(known.id);
      // 开着的时候路径才成了模板（比如刚把它所在的文件夹加进共享文件夹）：标记照主进程这次说的
      this.store.getState().setTemplate(known.id, info.template);
      return Promise.resolve();
    }
    const pending = this.adopting.get(info.docId);
    if (pending) return pending;
    const adopting = this.load(info).finally(() => this.adopting.delete(info.docId));
    this.adopting.set(info.docId, adopting);
    return adopting;
  }

  private async load(info: DocInfo): Promise<void> {
    const id = `engine-${++this.sequence}`;
    // 量“打开到首屏”用的起点；终点是画布第一次把视口里的瓦片画齐（`magpdf:first-screen:`）
    performance.mark(`magpdf:open:${id}`);
    const snapshot = await this.snapshotOf(info.docId);
    if (this.disposed) return;
    const document: EngineDocument = {
      id,
      path: info.path,
      title: info.title,
      draft: info.draft === true,
      tagged: info.tagged === true,
      taggedNoted: false,
      docId: info.docId,
      version: snapshot.version,
      pages: pagesOf(snapshot),
      pagesVersion: snapshot.version,
      pageWaiters: [],
      restores: 0,
      queue: Promise.resolve(),
      selectWhenListed: null,
      scopeWhenListed: null,
      history: 'idle',
      provider: new EngineTileProvider({
        transport: this.transport,
        target: (page) => {
          const pageId = document.pages[page]?.pageId;
          return document.docId === null || pageId === undefined
            ? null
            : { docId: document.docId, pageId };
        },
      }),
      editor: this.editorOf(id),
      changedVersion: snapshot.version,
      changeWaiters: [],
      tilting: new Set(),
      tilted: new Set(),
      repaintWatch: null,
    };
    // 先登记再放进 store：画布一挂载就会来要瓦片来源和修改入口
    this.documents.set(id, document);
    this.store.getState().openDocument(this.blankSnapshot(id, info.title, snapshot, info.unsaved));
    this.noteChecked(document, snapshot.pages);
    this.store.getState().setProtection(id, info);
    this.store.getState().setTemplate(id, info.template);
    this.store.getState().setFormFields(id, info.formFields === true);
    this.ensureAround(document, 0);
    // 界面重新加载时，引擎里的文档可能已经改过几步
    if (snapshot.version > 0) this.refreshHistory(document);
    void this.checkPageKinds(document);
  }

  private snapshotOf(docId: number): Promise<DocSnapshot> {
    const params: DocSnapshotParams = { docId };
    return this.transport.request<DocSnapshot>(METHOD.DOC_SNAPSHOT, params);
  }

  /**
   * 只有页面、还没有对象的快照。每一页都取一个新的修订号，画布据此把旧瓦片全部换掉。`unsaved`：从自动备份
   * 恢复的文档一打开就有没保存的修改（方案 9.3）。
   */
  private blankSnapshot(
    id: string,
    name: string,
    snapshot: DocSnapshot,
    unsaved: boolean,
  ): DocumentSnapshot {
    return {
      id,
      name,
      dirty: unsaved,
      version: snapshot.version,
      pages: [...snapshot.pages]
        .sort((a, b) => a.index - b.index)
        .map((page, index) => ({
          index,
          key: page.pageId,
          width: page.width,
          height: page.height,
          objects: [],
          revision: ++this.revision,
          unlisted: true,
          // 界面重新加载之后接回来的文档，引擎那边可能早就校验过了
          ...overlayOnlyOf(page),
        })),
    };
  }

  private find(docId: number): EngineDocument | undefined {
    for (const document of this.documents.values()) {
      if (document.docId === docId) return document;
    }
    return undefined;
  }

  /** 界面这边不再用这份文档了：释放瓦片来源，让引擎关掉它。 */
  private release(document: EngineDocument): void {
    if (this.autoCheck?.documentId === document.id) this.stopAutoCheck();
    this.documents.delete(document.id);
    this.releasePageWaiters(document, true);
    document.provider.dispose();
    if (document.docId === null) return;
    const params: DocCloseParams = { docId: document.docId, discard: true };
    this.transport.request(METHOD.DOC_CLOSE, params).catch((error: unknown) => {
      // 引擎正好在重启的话，文档本来就没了
      if (!isEngineRestarted(error)) console.error('doc.close 失败', error);
    });
  }

  // ---------- 快照的更新 ----------

  /** 改 store 里这份文档的快照；文档已经不在 store 里时什么也不做。 */
  private mutate(
    document: EngineDocument,
    update: (snapshot: DocumentSnapshot) => DocumentSnapshot,
  ): void {
    const current = this.store.getState().documents[document.id]?.snapshot;
    if (!current) return;
    const next = update(current);
    if (next !== current) this.store.getState().updateSnapshot(document.id, next);
  }

  /** 记下一页保真校验的结论：有值表示改不了原有对象（还分连添加行不行），null 表示可以修改。 */
  private setOverlayOnly(
    document: EngineDocument,
    index: number,
    overlay: NonNullable<PageSnapshot['overlayOnly']> | null,
  ): void {
    this.mutate(document, (snapshot) => {
      const page = snapshot.pages[index];
      const before = page?.overlayOnly ?? null;
      if (!page || (before?.reason === overlay?.reason && before?.readOnly === overlay?.readOnly)) {
        return snapshot;
      }
      const { overlayOnly: _before, ...rest } = page;
      const next = overlay === null ? rest : { ...rest, overlayOnly: overlay };
      return { ...snapshot, pages: snapshot.pages.map((p, i) => (i === index ? next : p)) };
    });
  }

  /**
   * 记下引擎给过保真校验结论的页（按页面编号）：信息面板的“页面”那一节，没有结论的页写“还没有检查”。页面快照
   * 不因此换对象。
   */
  private noteChecked(
    document: EngineDocument,
    pages: readonly Pick<PageInfo, 'pageId' | 'fidelity'>[],
  ): void {
    const keys = pages.filter((page) => page.fidelity !== 'pending').map((page) => page.pageId);
    if (keys.length > 0) this.store.getState().notePagesChecked(document.id, keys);
  }

  /** 换掉一页的快照。 */
  private patchPage(
    document: EngineDocument,
    index: number,
    patch: (page: PageSnapshot) => PageSnapshot,
  ): void {
    this.mutate(document, (snapshot) => ({
      ...snapshot,
      pages: snapshot.pages.map((page, i) => (i === index ? patch(page) : page)),
    }));
  }

  private pageSnapshot(document: EngineDocument, index: number): PageSnapshot | undefined {
    return this.store.getState().documents[document.id]?.snapshot.pages[index];
  }

  /** 这一页是不是只能叠加内容（按界面现在知道的）。 */
  private isOverlayOnly(document: EngineDocument, index: number): boolean {
    return this.pageSnapshot(document, index)?.overlayOnly !== undefined;
  }

  /**
   * 这几个对象里有没有因为这一页而改不了的：只能叠加内容的页上原有的（新加的对象可以改），连添加都不行的页上
   * 哪一个都是。
   */
  private touchesFrozen(document: EngineDocument, index: number, ids: readonly string[]): boolean {
    const page = this.pageSnapshot(document, index);
    if (!page?.overlayOnly) return false;
    return ids.some((id) =>
      isFrozenByPage(
        page,
        page.objects.find((object) => object.id === id),
      ),
    );
  }

  /** 改不了原有对象时说的话：连添加都不行的页说引擎给的原因。 */
  private frozenMessage(document: EngineDocument, index: number, otherwise: string): string {
    return readOnlyReason(this.pageSnapshot(document, index)) ?? otherwise;
  }

  /** 换掉几页上的对象列表（页序号 → 新列表的算法），画面的修订号不动。 */
  private patchObjects(
    document: EngineDocument,
    patches: ReadonlyMap<number, (objects: readonly PageObject[]) => readonly PageObject[]>,
  ): void {
    this.mutate(document, (snapshot) => ({
      ...snapshot,
      pages: snapshot.pages.map((page) => {
        const patch = patches.get(page.index);
        return patch ? { ...page, objects: patch(page.objects) } : page;
      }),
    }));
  }

  // ---------- 页面的对象 ----------

  /** 保证这一页和前后各一页的对象在取，或者已经取到。 */
  private ensureAround(document: EngineDocument, index: number): void {
    for (const i of [index, index + 1, index - 1]) {
      const page = document.pages[i];
      if (page && !page.loaded && page.loading === 0) void this.loadPage(document, i);
    }
  }

  /**
   * 套打文档（有底图）：“填写”页、状态栏的计数、打印前的提醒要看全部字段，没取过对象的页在后台一页一页取完
   * （一次一页，和别的请求穿插着来）。
   */
  private async loadRemaining(document: EngineDocument): Promise<void> {
    if (document.loadingRest) return;
    document.loadingRest = true;
    // 取过一次没取成的页不反复取
    const tried = new Set<EnginePage>();
    try {
      while (!this.disposed && this.documents.get(document.id) === document) {
        const index = document.pages.findIndex(
          (page) => !page.loaded && page.loading === 0 && !tried.has(page),
        );
        if (index < 0 || document.docId === null) return;
        tried.add(document.pages[index]!);
        await this.loadPage(document, index);
      }
    } finally {
      document.loadingRest = false;
    }
  }

  /** 第 `index` 页有几个设为不打印的对象：列过对象的页直接数快照，没列过的问引擎一次（不放进快照）。 */
  private async countNoPrint(document: EngineDocument, index: number): Promise<number> {
    const page = document.pages[index];
    const docId = document.docId;
    if (!page || docId === null) return 0;
    if (page.loaded) {
      const listed = this.store.getState().documents[document.id]?.snapshot.pages[index];
      return listed?.objects.filter((object) => object.noPrint).length ?? 0;
    }
    const summaries = await this.listObjects(docId, page.pageId);
    return summaries.filter((summary) => summary.noPrint).length;
  }

  /**
   * 页面的摆法和上次取到的不一样了（旋转、裁剪）：这一页的参考线按新旧矩阵换算，跟着页面内容走。
   */
  private followPage(document: EngineDocument, page: EnginePage, display: Matrix): void {
    const before = page.lastDisplay;
    page.lastDisplay = display;
    const back = before && invertMatrix(before);
    if (!before || !back || before.every((value, i) => Math.abs(value - display[i]!) < 1e-9)) {
      return;
    }
    this.store.getState().transformGuides(document.id, page.pageId, composeMatrix(back, display));
  }

  /** 引擎重启以后页面编号是新的：参考线按页的先后换到新编号上。 */
  private carryGuides(document: EngineDocument, before: readonly EnginePage[]): void {
    before.forEach((page, index) => {
      const next = document.pages[index];
      if (next && page.lastDisplay) next.lastDisplay = page.lastDisplay;
    });
    this.store.getState().rekeyGuides(document.id, (key) => {
      const index = before.findIndex((page) => page.pageId === key);
      return document.pages[index]?.pageId ?? null;
    });
  }

  /**
   * 取一页的对象列表放进 store（第一次还要先取这一页的旋转和可见区域）。
   * 已经取过的页再调就是重新取：文档变了之后以引擎的对象为准。
   */
  private async loadPage(document: EngineDocument, index: number): Promise<void> {
    const page = document.pages[index];
    const docId = document.docId;
    if (!page || docId === null) return;
    const turn = ++this.loadSequence;
    page.loading = turn;
    /** 这一次还作数吗：没有更新的一次加载，引擎也没有换，这一页也没有删掉 */
    const current = () =>
      page.loading === turn && document.docId === docId && document.pages.includes(page);
    try {
      let display = page.display;
      if (!display) {
        const params: DocSnapshotParams = { docId, pageIds: [page.pageId] };
        const detail = await this.transport.request<DocSnapshot>(METHOD.DOC_SNAPSHOT, params);
        const info = detail.pages[0];
        if (!info?.cropBox || info.rotate === undefined || info.rotate === null) {
          throw new Error('doc.snapshot 没有给出页面的旋转和可见区域');
        }
        if (!current()) return;
        display = displayMatrix({ cropBox: info.cropBox, rotate: info.rotate });
        page.display = display;
        this.followPage(document, page, display);
        // 信息面板的“页面”要写
        const { rotate, cropBox } = info;
        this.patchPage(document, document.pages.indexOf(page), (p) => ({ ...p, rotate, cropBox }));
        if (info.fidelity !== 'pending') {
          const at = document.pages.indexOf(page);
          this.setOverlayOnly(document, at, overlayOnlyOf(info).overlayOnly ?? null);
        }
        this.noteChecked(document, [info]);
      }
      const summaries = await this.listObjects(docId, page.pageId);
      if (!current()) return;
      page.loading = 0;
      if (page.pendingEdits > 0) {
        // 这份列表不含界面上已经先改的那几步，现在换上去对象会跳回原处；等那几步有了结果再取
        page.reloadAfterEdits = true;
        return;
      }
      // 原来取过的页这一次是文档改了之后重新取的
      const reloaded = page.loaded;
      page.loaded = true;
      const matrix = display;
      // 取的过程中删过页的话，这一页可能换了位置：按现在的页序号起对象 id
      const at = document.pages.indexOf(page);
      const objects = summaries.map((summary) => toPageObject(at, summary, matrix));
      const before = this.store.getState().documents[document.id]?.snapshot.pages[at]?.objects;
      this.patchPage(document, at, ({ unlisted: _unlisted, ...rest }) => ({ ...rest, objects }));
      if (objects.some((object) => object.backdrop)) void this.loadRemaining(document);
      // 改完之后框里的字放不下了：状态栏说一次（方案 10.6）
      const overflowing = reloaded && before && newlyOverflowing(before, objects);
      if (overflowing) {
        this.store.getState().setStatusMessage(overflowStatus(overflowing), 'warning');
      }
      const wanted = document.selectWhenListed;
      if (wanted && this.shownNow(document, wanted)) {
        document.selectWhenListed = null;
        this.store.getState().setSelection(document.id, wanted);
      }
      this.followMovedScope(document);
    } catch (error) {
      if (page.loading === turn) page.loading = 0;
      // 引擎重启时请求会失败；文档恢复之后会重新取
      if (!isEngineRestarted(error)) console.error('取页面对象失败', error);
    }
  }

  /** 一页的全部对象，按层级从下到上。对象多的页分几次取（《接口协议》5.3）。 */
  private async listObjects(docId: number, pageId: number): Promise<ObjectSummary[]> {
    const all: ObjectSummary[] = [];
    for (;;) {
      const params: ObjListParams = { docId, pageId, offset: all.length, limit: OBJ_LIST_MAX };
      const batch = await this.transport.request<ObjectSummary[]>(METHOD.OBJ_LIST, params);
      all.push(...batch);
      if (batch.length < OBJ_LIST_MAX) return all;
    }
  }

  // ---------- 修改 ----------

  /** 文档的修改入口。按 id 现找文档：文档关掉之后这些调用什么也不做。 */
  private editorOf(id: string): DocumentEditor {
    const on = (run: (document: EngineDocument) => void) => {
      const document = this.documents.get(id);
      if (document) run(document);
    };
    return {
      transformObjects: (changes, label) =>
        on((document) => this.transformObjects(document, changes, label)),
      deleteObjects: (ids, options, feedback) => {
        const document = this.documents.get(id);
        // 等着结果的人要有个回话：文档已经关了时告诉它没做成
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.deleteObjects(document, ids, options?.withSeamGroup === true, feedback);
      },
      placeComponent: (page, kind, at, values, feedback, placed) =>
        on((document) => this.placeComponent(document, page, kind, at, values, feedback, placed)),
      placeImage: (page, file, at, kind, placed) =>
        on((document) => this.placeImage(document, page, file, at, kind ?? 'image', placed)),
      insertShape: (page, request, feedback, placed) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.insertShape(document, page, request, feedback, placed);
      },
      placeSeamSeal: (request, feedback) =>
        on((document) => this.placeSeamSeal(document, request, feedback)),
      cropPage: (page, rect) => on((document) => this.cropPage(document, page, rect)),
      setImageOpacity: (objectId, opacity) =>
        on((document) => this.setImageOpacity(document, objectId, opacity)),
      updateComponent: (objectId, values, feedback, at) =>
        on((document) => this.updateComponent(document, objectId, values, feedback, at)),
      setField: (objectId, name, feedback) =>
        on((document) => this.setField(document, objectId, name, feedback)),
      setTabOrder: (page, ids, feedback) =>
        on((document) => this.setTabOrder(document, page, ids, feedback)),
      readText: async (objectId) => {
        const document = this.documents.get(id);
        return document ? this.readText(document, objectId) : null;
      },
      readTextLine: async (objectId) => {
        const document = this.documents.get(id);
        return document ? this.readTextLine(document, objectId) : null;
      },
      checkText: async (objectId, text, scope) => {
        const document = this.documents.get(id);
        return document ? this.checkText(id, document, objectId, text, scope) : null;
      },
      setText: (objectId, text, options?: SetTextOptions) =>
        on((document) => this.setText(document, objectId, text, options?.scope ?? 'object')),
      readStyle: async (objectId) => {
        const document = this.documents.get(id);
        return document ? this.readStyle(document, objectId) : { fill: null, stroke: null };
      },
      readStyles: async (objectIds) => {
        const document = this.documents.get(id);
        return document ? this.readStyles(document, objectIds) : [];
      },
      setFill: (objectIds, color, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.setFill(document, objectIds, color, feedback);
      },
      setPaint: (objectIds, role, color, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.setPaint(document, objectIds, role, color, feedback);
      },
      objectColors: (objectIds) => this.objectColors(id, objectIds),
      documentColors: (pages) => this.documentColors(id, pages),
      pickColor: (page, at, scale) => this.pickColor(id, page, at, scale),
      showColor: (color) => this.showColor(id, color),
      setPathStyle: (objectIds, patch, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.setPathStyle(document, objectIds, patch, feedback);
      },
      setBlendMode: (objectIds, blendMode, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.setStyle(document, objectIds, { blendMode }, feedback);
      },
      listFonts: () => this.systemFonts(),
      useBuiltinFont: (name, bold) => this.useBuiltinFont(name, bold),
      documentFonts: (pages) => this.documentFonts(id, pages),
      checkFidelity: (pages) => this.checkFidelity(id, pages),
      objectMarks: (pages) => this.objectMarks(id, pages),
      setTextFont: (objectId, change, feedback) =>
        on((document) => this.setTextFont(document, objectId, change, feedback)),
      explodeForm: (objectId, feedback) =>
        on((document) => this.explodeForm(document, objectId, feedback)),
      dissolveComponents: (objectIds, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.dissolveComponents(document, objectIds, feedback);
      },
      readBarcode: (objectId) => this.readBarcode(id, objectId),
      checkNumbers: (page) => this.checkNumbers(id, page),
      setClip: (objectIds, shape, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.setClip(document, objectIds, shape, feedback);
      },
      readImageCrop: (objectId) => this.readImageCrop(id, objectId),
      cropImage: (objectId, rect, feedback) => {
        const document = this.documents.get(id);
        // 裁剪对话框等着回话：文档已经关了时告诉它没做成
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.cropImage(document, objectId, rect, feedback);
      },
      replaceImage: (objectId, file, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.replaceImage(document, objectId, file, feedback);
      },
      reorder: (objectIds, op) => on((document) => this.reorder(document, objectIds, op)),
      regroup: (move, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.regroup(document, move, feedback);
      },
      canRegroup: () => !this.missingMethods.has(METHOD.EDIT_REGROUP),
      groupObjects: (objectIds, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.groupObjects(document, objectIds, feedback);
      },
      ungroupObjects: (objectIds, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.ungroupObjects(document, objectIds, feedback);
      },
      setMeta: (target, patch, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback?.failed(t.host.cannotEdit);
        else this.setMeta(document, target, patch, feedback);
      },
      countNoPrint: async (page) => {
        const document = this.documents.get(id);
        return document ? this.countNoPrint(document, page) : 0;
      },
      copyObjects: (objectIds, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.copyObjects(document, objectIds, feedback);
      },
      cutObjects: (objectIds, options, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.cutObjects(document, objectIds, options.withSeamGroup === true, feedback);
      },
      pasteObjects: (page, token, center, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.pasteObjects(document, page, token, center, feedback);
      },
      duplicateObjects: (objectIds, offset, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.duplicateObjects(document, objectIds, offset, feedback);
      },
      pasteImage: (page, file, center, feedback) => {
        const document = this.documents.get(id);
        if (!document) feedback.failed(t.host.cannotEdit);
        else this.pasteImage(document, page, file, center, feedback);
      },
      pageKey: (page) => this.documents.get(id)?.pages[page]?.pageId ?? null,
      undo: () => on((document) => this.stepHistory(document, METHOD.HISTORY_UNDO)),
      redo: () => on((document) => this.stepHistory(document, METHOD.HISTORY_REDO)),
      jumpHistory: (index) => on((document) => this.jumpHistory(document, index)),
    };
  }

  private jumpHistory(document: EngineDocument, index: number): void {
    this.enqueue(document, [], () =>
      this.thenReread(document, () =>
        this.dropSaid(() =>
          this.command(document, METHOD.HISTORY_JUMP, (docId) => {
            const params: HistoryJumpParams = { docId, index };
            return params;
          }),
        ),
      ),
    );
  }

  /**
   * 向引擎要一份撤销栈，换掉 store 里的历史记录。文档每变一次都要一份；上一份还没回来时只记下要再取，
   * 回来之后再取一次，不让请求堆起来。
   */
  private refreshHistory(document: EngineDocument): void {
    if (document.history === 'loading' || document.history === 'stale') {
      document.history = 'stale';
      return;
    }
    const docId = document.docId;
    if (docId === null) return;
    document.history = 'loading';
    const params: HistoryParams = { docId };
    this.transport
      .request<HistoryList>(METHOD.HISTORY_LIST, params)
      .then(
        (list) => {
          if (document.docId !== docId || !this.documents.has(document.id)) return;
          this.store
            .getState()
            .setHistory(
              document.id,
              [t.history.opened, ...list.entries.map((entry) => entry.label)],
              list.current,
            );
        },
        (error: unknown) => {
          if (!isEngineRestarted(error)) console.error('history.list 失败', error);
        },
      )
      .finally(() => {
        const again = document.history === 'stale';
        document.history = 'idle';
        if (again) this.refreshHistory(document);
      });
  }

  /**
   * 变换对象，一步撤销。只有一页、一个矩阵的移动和缩放照旧用 `edit.transform`；跨页、各单位各自的矩阵（对齐、分布），
   * 或者要在历史记录里换个叫法的，用 `edit.transformEach`。
   */
  private transformObjects(
    document: EngineDocument,
    changes: readonly PageTransform[],
    label?: TransformLabel,
  ): void {
    // 工具不会让只能叠加内容的页上原有的对象动起来；这里再拦一道，这样的命令一个对象也不发给引擎
    if (changes.some((change) => this.touchesFrozen(document, change.page, change.ids))) return;
    // 同一页上矩阵一样的合成一项：各页的旋转和可见区域可以不同，换到用户空间之后矩阵也就不同
    const items = new Map<string, TransformItem>();
    const moved = new Map<number, Map<string, Matrix>>();
    for (const change of changes) {
      // 一点都没动的不发；全都没动时不发命令
      if (isIdentity(change.matrix)) continue;
      const display = document.pages[change.page]?.display;
      const matrix = display && pageTransformToUser(display, change.matrix);
      const ids = engineIds(change.ids);
      if (!matrix || ids.length === 0) continue;
      const key = `${change.page} ${matrix.join(' ')}`;
      const item = items.get(key);
      if (item) item.ids.push(...ids);
      else items.set(key, { ids, matrix: [...matrix] as TransformItem['matrix'] });
      let page = moved.get(change.page);
      if (!page) moved.set(change.page, (page = new Map()));
      for (const id of change.ids) page.set(id, change.matrix);
    }
    if (items.size === 0) return;
    if (items.size > TRANSFORM_ITEMS_MAX) {
      const message = format(t.transform.tooMany, { n: TRANSFORM_ITEMS_MAX });
      this.store.getState().setStatusMessage(message, 'warning');
      return;
    }
    // 先按预期把包围盒挪过去，不等引擎；引擎的结果到了以它为准
    const patches = new Map<number, (objects: readonly PageObject[]) => readonly PageObject[]>();
    for (const [index, matrices] of moved) {
      patches.set(index, (objects) =>
        objects.map((object) => {
          const matrix = matrices.get(object.id);
          return matrix ? { ...object, bbox: transformRect(matrix, object.bbox) } : object;
        }),
      );
    }
    this.patchObjects(document, patches);
    const [first] = items.values();
    const single = items.size === 1 && (label === undefined || label === 'transform');
    this.enqueue(document, [...patches.keys()], () =>
      this.command(
        document,
        single ? METHOD.EDIT_TRANSFORM : METHOD.EDIT_TRANSFORM_EACH,
        (docId, baseVersion) => {
          if (single) {
            // 剪切路径默认跟着对象一起动（方案 4.1）
            const params: EditTransformParams = {
              docId,
              baseVersion,
              ...first!,
              clipFollows: true,
            };
            return params;
          }
          const params: EditTransformEachParams = {
            docId,
            baseVersion,
            items: [...items.values()],
            ...(label ? { label } : {}),
          };
          return params;
        },
      ),
    );
  }

  /**
   * 删除对象。`withSeamGroup` 为真时，选中的骑缝章分片所在的整枚章（别的页上的分片）由引擎一起删，还是一条命令；
   * 别的页上的分片界面不先去掉，随引擎的修改通知回来。给了 `feedback` 的话做成了叫 `done`，做不成叫 `failed`
   * （由它说原因，不弹框）。
   */
  private deleteObjects(
    document: EngineDocument,
    ids: readonly string[],
    withSeamGroup: boolean,
    feedback?: EditFeedback,
  ): void {
    const targets = engineIds(ids);
    if (targets.length === 0) {
      feedback?.done?.();
      return;
    }
    const gone = new Set(ids);
    const patches = new Map<number, (objects: readonly PageObject[]) => readonly PageObject[]>();
    for (const id of ids) {
      const page = pageOfObject(id);
      if (page !== null) patches.set(page, (objects) => objects.filter((o) => !gone.has(o.id)));
    }
    const frozenPage = [...patches.keys()].find((page) => this.touchesFrozen(document, page, ids));
    if (frozenPage !== undefined) {
      feedback?.failed(this.frozenMessage(document, frozenPage, t.host.cannotEdit));
      return;
    }
    this.patchObjects(document, patches);
    // 几页上的对象一起删是一条命令，撤销时一起回来
    this.enqueue(
      document,
      [...patches.keys()],
      () => this.sendDelete(document, targets, withSeamGroup).then(() => feedback?.done?.()),
      feedback,
      // 整枚章一起删时，引擎拒绝的可能是别的页
      withSeamGroup ? [] : [...patches.keys()],
    );
  }

  /** 发 `edit.delete`。 */
  private async sendDelete(
    document: EngineDocument,
    targets: readonly number[],
    withSeamGroup: boolean,
  ): Promise<void> {
    try {
      await this.command(document, METHOD.EDIT_DELETE, (docId, baseVersion) => {
        const params: EditDeleteParams = {
          docId,
          baseVersion,
          ids: [...targets],
          ...(withSeamGroup ? { withSeamGroup: true } : {}),
        };
        return params;
      });
    } catch (error) {
      // 整枚章有分片在只能添加内容的页上（存盘重开之后）：引擎整条命令都不做。这种拒绝平常不弹框
      // （对象回到原处，提示条在那一页上），可那一页用户多半没在看，要说一声为什么一条也没删。
      if (withSeamGroup && isRpcError(error) && error.code === ERROR_CODE.E_PAGE_OVERLAY_ONLY) {
        // 连添加都不行的页引擎说了原因，照它说
        const message = isReadOnlyRefusal(error) ? error.message : t.seam.deleteAllRefused;
        this.store.getState().setStatusMessage(message, 'warning');
      }
      this.promptRefused(document.id, error);
      throw error;
    }
  }

  /**
   * 置入组件。界面上不先画：组件长什么样要引擎生成之后才知道，`doc.changed` 到了这一页重画、重新取对象，
   * 新对象出现在列表里时选中它。只能叠加内容的页也能放（方案 2.3）。
   */
  private placeComponent(
    document: EngineDocument,
    index: number,
    kind: PlaceableComponent,
    at: Point,
    values?: Partial<ComponentValues>,
    feedback?: EditFeedback,
    placed?: () => void,
  ): void {
    const page = document.pages[index];
    const back = page?.display && invertMatrix(page.display);
    if (!page || !back) {
      feedback?.failed(t.host.pageNotReady);
      return;
    }
    const user = applyMatrix(back, at.x, at.y);
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () => {
        const result = await this.command<CompPlaceResult>(
          document,
          METHOD.COMP_PLACE,
          (docId, baseVersion) => {
            const params: CompPlaceParams = {
              docId,
              baseVersion,
              pageId: page.pageId,
              type: kind,
              params: { ...values },
              at: [user.x, user.y],
            };
            return params;
          },
        );
        this.selectPlacedObject(document, document.pages.indexOf(page), result.compId);
        feedback?.done?.();
        placed?.();
      }),
      feedback,
      [index],
    );
  }

  private placeImage(
    document: EngineDocument,
    index: number,
    file: File,
    at: Point,
    kind: ImageKind,
    placed?: () => void,
  ): void {
    const page = document.pages[index];
    if (!page) return;
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () => {
        const data = await imageFileData(file);
        const result = await this.command<CompPlaceResult>(
          document,
          METHOD.COMP_PLACE_IMAGE,
          (docId, baseVersion) => {
            const params: CompPlaceImageParams = {
              docId,
              baseVersion,
              pageId: page.pageId,
              at: [at.x, at.y],
              name: file.name,
              data,
              ...(kind === 'image' ? {} : { kind }),
            };
            return params;
          },
        );
        this.selectPlacedObject(document, document.pages.indexOf(page), result.compId);
        placed?.();
      }),
      undefined,
      [index],
    );
  }

  /**
   * 画一个形状（`edit.insertShape`）。坐标和置入图片一样直接给页面坐标，页面的旋转由引擎消化；只能叠加内容的页上
   * 也能画。界面上不先画：`doc.changed` 到了重画、重新取对象，新对象列出来时选中它。
   */
  private insertShape(
    document: EngineDocument,
    index: number,
    request: ShapeRequest,
    feedback?: EditFeedback,
    placed?: () => void,
  ): void {
    const page = document.pages[index];
    const paint = (hex: string | null, original: OriginalColor | undefined) =>
      hex === null ? null : wireColor(original ? { hex, original } : { hex }, document.id);
    const fill = paint(request.fill, request.fillOriginal);
    const stroke = paint(request.stroke, request.strokeOriginal);
    if (!page || (!fill && !stroke)) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    const { shape, from, to, lineWidth, dash, radius } = request;
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () => {
        const result = await this.command<CompPlaceResult>(
          document,
          METHOD.EDIT_INSERT_SHAPE,
          (docId, baseVersion) => {
            const params: EditInsertShapeParams = {
              docId,
              baseVersion,
              pageId: page.pageId,
              shape,
              from: [from.x, from.y],
              to: [to.x, to.y],
              style: {
                ...(fill ? { fill } : {}),
                ...(stroke ? { stroke } : {}),
                lineWidth,
                dash,
                opacity: 1,
              },
              ...(shape === 'roundRect' && radius !== undefined ? { radius } : {}),
            };
            return params;
          },
        );
        this.selectPlacedObject(document, document.pages.indexOf(page), result.compId);
        feedback?.done?.();
        placed?.();
      }),
      feedback,
      [index],
    );
  }

  /**
   * 盖骑缝章（`comp.placeSeamSeal`）：页序号在这里换成页本身，排队等着的时候页挪了位置、删了，盖的还是这几页。
   * 界面上不先画：分片随 `doc.changed` 回来，第一个页上新的那一条列出来时选中它。引擎拒绝（5001）的原因在
   * `data.checks[0].message` 里，交给 `feedback.failed`。
   */
  private placeSeamSeal(
    document: EngineDocument,
    request: SeamSealRequest,
    feedback?: EditFeedback<{ pages: number }>,
  ): void {
    const pages = request.pages.flatMap((index) => document.pages[index] ?? []);
    if (pages.length !== request.pages.length || pages.length === 0) {
      feedback?.failed(t.host.pageNotReady);
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        const result = await this.command<CompPlaceSeamSealResult>(
          document,
          METHOD.COMP_PLACE_SEAM_SEAL,
          (docId, baseVersion) => {
            const params: CompPlaceSeamSealParams = {
              docId,
              baseVersion,
              pageIds: pages.map((page) => page.pageId),
              name: request.name,
              data: request.data,
              edge: request.edge,
              width: request.width,
              ...(request.top === null ? {} : { top: request.top }),
            };
            return params;
          },
        ).catch((error: unknown) => {
          throw withCheckMessage(error);
        });
        const first = result.compIds[0];
        if (first !== undefined) {
          this.selectPlacedObject(document, document.pages.indexOf(pages[0]!), first);
        }
        feedback?.done?.({ pages: pages.length });
      },
      feedback,
      request.pages,
    );
  }

  private selectPlacedObject(document: EngineDocument, index: number, engineId: number): void {
    this.selectPlacedObjects(document, index, [engineId]);
  }

  /**
   * 选中刚做出来的对象（引擎编号 `created`，都在第 `index` 页上）：已经在对象列表里就马上选，还没有就等它们
   * 都列出来再选（`loadPage`）。
   */
  private selectPlacedObjects(
    document: EngineDocument,
    index: number,
    created: readonly number[],
  ): void {
    // 页在等的时候删掉了
    if (index < 0) return;
    this.selectWhenShown(
      document,
      created.map((engineId) => objectId(index, engineId)),
    );
  }

  /** 选中这几个对象（可以在几页上）：见 {@link shownNow}，还看不到的记下来，`loadPage` 列出来再选。 */
  private selectWhenShown(document: EngineDocument, ids: readonly string[]): void {
    // 什么也没做出来
    if (ids.length === 0) return;
    if (this.shownNow(document, ids)) this.store.getState().setSelection(document.id, ids);
    else document.selectWhenListed = ids;
  }

  /**
   * 这几个对象是不是都在对象列表里了，所在的页也没有在重新取。正在重新取的话（改字之后 `doc.changed` 带起来的）
   * 现在列表里的位置已经过时，等新列表回来和它一起换：先选的话选框先画在旧位置上再跳，选区一变，对象很多的页上
   * 图层面板还要多渲染一遍。
   */
  private shownNow(document: EngineDocument, ids: readonly string[]): boolean {
    const doc = this.store.getState().documents[document.id];
    return (
      doc !== undefined &&
      ids.every(
        (id) =>
          (document.pages[pageOfObject(id) ?? -1]?.loading ?? 0) === 0 &&
          findObject(doc, id) !== undefined,
      )
    );
  }

  private updateComponent(
    document: EngineDocument,
    id: string,
    values: Partial<ComponentValues>,
    feedback?: EditFeedback,
    at?: Point,
  ): void {
    const [compId] = engineIds([id]);
    if (compId === undefined) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    // 要挪左上角的话换成 PDF 用户空间（同置入）
    let user: Point | undefined;
    if (at) {
      const display = document.pages[pageOfObject(id) ?? -1]?.display;
      const back = display && invertMatrix(display);
      if (!back) {
        feedback?.failed(t.host.pageNotReady);
        return;
      }
      user = applyMatrix(back, at.x, at.y);
    }
    this.enqueue(
      document,
      [],
      async () => {
        await this.command(document, METHOD.COMP_UPDATE, (docId, baseVersion) => {
          const params: CompUpdateParams = {
            docId,
            baseVersion,
            compId,
            params: { ...values },
            ...(user ? { at: [user.x, user.y] } : {}),
          };
          return params;
        });
        feedback?.done?.();
      },
      feedback,
      pagesOfObjects([id]),
    );
  }

  /** 给字段起名字（`comp.setField`），名字随对象列表回来。 */
  private setField(
    document: EngineDocument,
    id: string,
    name: string,
    feedback?: EditFeedback,
  ): void {
    const [compId] = engineIds([id]);
    if (compId === undefined) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        await this.command(document, METHOD.COMP_SET_FIELD, (docId, baseVersion) => {
          const params: CompSetFieldParams = { docId, baseVersion, compId, name };
          return params;
        });
        feedback?.done?.();
      },
      feedback,
      pagesOfObjects([id]),
    );
  }

  /** 设置一页上字段的填写顺序（`comp.setTabOrder`）。页序号在调用时换成页本身。 */
  private setTabOrder(
    document: EngineDocument,
    index: number,
    ids: readonly string[],
    feedback?: EditFeedback,
  ): void {
    const page = document.pages[index];
    const compIds = engineIds(ids);
    if (!page || compIds.length === 0 || compIds.length !== ids.length) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        await this.command(document, METHOD.COMP_SET_TAB_ORDER, (docId, baseVersion) => {
          const params: CompSetTabOrderParams = {
            docId,
            baseVersion,
            pageId: page.pageId,
            compIds,
          };
          return params;
        });
        feedback?.done?.();
      },
      feedback,
      [index],
    );
  }

  /**
   * 系统字体列表：整个会话问一次（引擎进程里字体也只扫一次），之后用缓存。问失败了不缓存，下一次再问。
   * 引擎重启不用重问：系统里的字体没有变。
   */
  private systemFonts(): Promise<readonly SystemFont[]> {
    if (this.fontList) return this.fontList;
    const request = this.transport
      .request<FontSystemResult>(METHOD.FONT_SYSTEM, {})
      .then((result) => result.fonts);
    this.fontList = request;
    request.catch(() => {
      if (this.fontList === request) this.fontList = null;
    });
    return request;
  }

  /**
   * 让 `name` 指的内置字体能在页面上显示（见 {@link DocumentEditor.useBuiltinFont}）：按字体列表认出是哪个内置
   * 字体、哪个文件，装进页面。不是内置字体、读不到字体列表、装不上时是 null。
   */
  private async useBuiltinFont(name: string, bold: boolean): Promise<BuiltinFontUse | null> {
    const loader = this.builtinFonts;
    if (!loader || name.trim() === '') return null;
    const fonts = await this.systemFonts().catch((): readonly SystemFont[] => []);
    const face = builtinFaceFor(name, bold, fonts);
    if (!face || !(await loader.load(face))) return null;
    return { family: face.family, weight: face.weight };
  }

  /**
   * 这几页（页序号）用到的字体（`font.document`，字体面板用）。只读：不排进修改的队列（排进去会让后面的修改等着
   * 它），但先等调用时已经排着的修改都有了结果再问，查到的是改完的样子。页序号在调用时就换成页本身：等的时候
   * 页挪了位置也还是这几页；等完了删掉的页不问。结果里的页序号是回来时的页序号，删掉了的页没有。
   * 文档关了、引擎正在重启时拒绝；等完之后问的页一页都不在了（删光了，或者引擎重启换了页面的记录）也拒绝，
   * 免得把“没查到”当成“没有字体”。
   */
  private async documentFonts(
    documentId: string,
    indexes: readonly number[],
  ): Promise<readonly PageFontList[]> {
    const query = await this.pagesToQuery(documentId, indexes);
    if (!query) return [];
    const { document, docId, pages } = query;
    const params: FontDocumentParams = { docId, pageIds: pages.map((page) => page.pageId) };
    const result = await this.transport.request<FontDocumentResult>(METHOD.FONT_DOCUMENT, params);
    // 问的时候页又挪了位置、删了：页序号按现在的算，删掉了的页不报
    return result.pages.flatMap((entry) => {
      const index = indexNow(document, pages, entry.pageId);
      return index < 0 ? [] : [{ page: index, fonts: entry.fonts }];
    });
  }

  /**
   * 这几页原有的内容能不能改（见 {@link DocumentEditor.checkFidelity}）：请引擎校验（校验过的引擎直接用缓存的结论），
   * 回话以后从快照里读结论。结论另外随 `fidelity.result` 事件记进界面，和后台校验一样。
   */
  private async checkFidelity(
    documentId: string,
    indexes: readonly number[],
  ): Promise<readonly PageEditability[]> {
    const query = await this.pagesToQuery(documentId, indexes);
    if (!query) return [];
    const { document, docId, pages } = query;
    const pageIds = pages.map((page) => page.pageId);
    const check: FidelityCheckParams = { docId, pageIds };
    await this.transport.request(METHOD.FIDELITY_CHECK, check);
    const params: DocSnapshotParams = { docId, pageIds };
    const snapshot = await this.transport.request<DocSnapshot>(METHOD.DOC_SNAPSHOT, params);
    return snapshot.pages.flatMap((info) => {
      const index = indexNow(document, pages, info.pageId);
      if (index < 0 || info.fidelity === 'pending') return [];
      const editable = info.fidelity === 'ok' ? 'full' : info.readOnly ? 'viewOnly' : 'addOnly';
      return [{ page: index, editable }];
    });
  }

  /** 这几页锁定了几个对象、有没有识别文字层（见 {@link DocumentEditor.objectMarks}）。一页一页取对象列表。 */
  private async objectMarks(
    documentId: string,
    indexes: readonly number[],
  ): Promise<readonly PageObjectMarks[]> {
    const query = await this.pagesToQuery(documentId, indexes);
    if (!query) return [];
    const { document, docId, pages } = query;
    const listed: { page: EnginePage; objects: ObjectSummary[] }[] = [];
    for (const page of pages) {
      listed.push({ page, objects: await this.listObjects(docId, page.pageId) });
    }
    return listed.flatMap(({ page, objects }) => {
      const index = document.pages.indexOf(page);
      if (index < 0) return [];
      const locked = objects.filter((object) => object.locked && !object.backdrop).length;
      const textLayer = objects.some((object) => object.ocrText);
      return [{ page: index, locked, textLayer }];
    });
  }

  /**
   * 按页的只读查询（字体、保真、对象上记着的事）开问之前：页序号在调用时就换成页本身，等这份文档排着的修改都有了
   * 结果，删掉了的页去掉。一页也没要时返回 null；文档关了、引擎正在重启、要的页一页都不在了时拒绝。
   */
  private async pagesToQuery(
    documentId: string,
    indexes: readonly number[],
  ): Promise<{ document: EngineDocument; docId: number; pages: EnginePage[] } | null> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.fonts.documentGone);
    const wanted = [...new Set(indexes.flatMap((index) => document.pages[index] ?? []))];
    if (wanted.length === 0) return null;
    const docId = await this.idleDocId(documentId, document);
    // 排队期间删掉了的页不问
    const pages = wanted.filter((page) => document.pages.includes(page));
    if (pages.length === 0) throw new Error(t.fonts.pagesGone);
    return { document, docId, pages };
  }

  /**
   * 只读的查询（字体、颜色）先等这份文档排着的修改都有了结果，问到的是改完的样子。文档关了、引擎正在重启时拒绝；
   * 返回引擎里的文档编号。
   */
  private async idleDocId(documentId: string, document: EngineDocument): Promise<number> {
    await document.queue;
    if (this.documents.get(documentId) !== document) throw new Error(t.fonts.documentGone);
    return this.runningDocId(document);
  }

  private runningDocId(document: EngineDocument): number {
    if (document.docId === null) {
      const restarting: RpcError = {
        code: ERROR_CODE.E_ENGINE_RESTARTED,
        message: t.fonts.engineRestarting,
      };
      throw restarting;
    }
    return document.docId;
  }

  // ---------- 条码回读、编号检查（只读） ----------

  /**
   * 问一个引擎可能还没有的只读方法：引擎回“未知方法”时给 null（界面什么也不显示、不报错），这一次运行里不再问。
   */
  private async askOptional<T>(method: string, params: unknown): Promise<T | null> {
    if (this.missingMethods.has(method)) return null;
    try {
      return await this.transport.request<T>(method, params);
    } catch (error) {
      if (!isUnknownMethod(error, method)) throw error;
      this.missingMethods.add(method);
      return null;
    }
  }

  /** 读一个对象里的条码（`barcode.read`）。隐藏的对象画的时候去掉。 */
  private async readBarcode(documentId: string, id: string): Promise<BarcodeRead | null> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.fonts.documentGone);
    const [target] = engineIds([id]);
    if (target === undefined || this.missingMethods.has(METHOD.BARCODE_READ)) return null;
    const docId = await this.idleDocId(documentId, document);
    const params: BarcodeReadParams = { docId, id: target, ...this.hiddenParam(documentId) };
    return this.askOptional<BarcodeRead>(METHOD.BARCODE_READ, params);
  }

  /** 查一页原有文字里的箱号、空运单号（`text.checkNumbers`）。页序号换成页本身，排队等着时页挪了位置不会查错页。 */
  private async checkNumbers(documentId: string, index: number): Promise<WrongNumbers | null> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.fonts.documentGone);
    if (this.missingMethods.has(METHOD.TEXT_CHECK_NUMBERS)) return null;
    const page = document.pages[index];
    if (!page) throw new Error(t.fonts.pagesGone);
    const docId = await this.idleDocId(documentId, document);
    if (!document.pages.includes(page)) throw new Error(t.fonts.pagesGone);
    const params: TextCheckNumbersParams = {
      docId,
      pageId: page.pageId,
      ...this.hiddenParam(documentId),
    };
    return this.askOptional<WrongNumbers>(METHOD.TEXT_CHECK_NUMBERS, params);
  }

  // ---------- 颜色（颜色面板、吸管） ----------

  /** 这几页上用到的颜色（`color.document`）。页序号的换法和 {@link documentFonts} 一样。 */
  private async documentColors(
    documentId: string,
    indexes: readonly number[],
  ): Promise<readonly PageColorList[]> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.fonts.documentGone);
    const wanted = [...new Set(indexes.flatMap((index) => document.pages[index] ?? []))];
    if (wanted.length === 0) return [];
    const docId = await this.idleDocId(documentId, document);
    const pages = wanted.filter((page) => document.pages.includes(page));
    if (pages.length === 0) throw new Error(t.fonts.pagesGone);
    const params: ColorDocumentParams = { docId, pageIds: pages.map((page) => page.pageId) };
    const result = await this.transport.request<PageColors[]>(METHOD.COLOR_DOCUMENT, params);
    return result.flatMap((entry) => {
      const page = pages.find((candidate) => candidate.pageId === entry.pageId);
      const index = page ? document.pages.indexOf(page) : -1;
      if (index < 0) return [];
      const colors = entry.colors.map(({ swatch, count }) => ({
        color: swatchColor(swatch, documentId),
        count,
      }));
      return [{ page: index, colors }];
    });
  }

  /** 几个对象文件里写的填充色、描边色（`color.objects`），和 `ids` 一样的先后。 */
  private async objectColors(
    documentId: string,
    ids: readonly string[],
  ): Promise<readonly ObjectColorInfo[]> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.fonts.documentGone);
    const targets = engineIds(ids);
    if (ids.length === 0 || targets.length !== ids.length) return [];
    const docId = await this.idleDocId(documentId, document);
    const params: ColorObjectsParams = { docId, ids: targets };
    const result = await this.transport.request<ObjectColors[]>(METHOD.COLOR_OBJECTS, params);
    return ids.map((id, i) => {
      const { fill, stroke } = result[i] ?? {};
      return {
        id,
        fill: fill ? swatchColor(fill, documentId) : null,
        stroke: stroke ? swatchColor(stroke, documentId) : null,
      };
    });
  }

  /**
   * 吸一页上某个点的颜色（`color.pick`，吸管），隐藏着的对象不算。`at` 是页面坐标，按这一页的显示矩阵换成 PDF
   * 用户空间。页序号在调用时就换成页本身，和别的只读查询一样先等排着的修改。
   */
  private async pickColor(
    documentId: string,
    index: number,
    at: Point,
    scale: number,
  ): Promise<PickedColorInfo> {
    const document = this.documents.get(documentId);
    const page = document?.pages[index];
    if (!document || !page) throw new Error(t.host.pageUnavailable);
    await this.idleDocId(documentId, document);
    if (!document.pages.includes(page)) throw new Error(t.host.pageUnavailable);
    const display = page.display ?? (await this.displayOf(document, page));
    const back = display && invertMatrix(display);
    if (!back) throw new Error(t.host.pageUnavailable);
    const user = applyMatrix(back, at.x, at.y);
    const params: ColorPickParams = {
      docId: this.runningDocId(document),
      pageId: page.pageId,
      point: [user.x, user.y],
      scale,
      ...this.hiddenParam(documentId),
    };
    const picked = await this.transport.request<PickedColor>(METHOD.COLOR_PICK, params);
    const now = document.pages.indexOf(page);
    return {
      color: swatchColor(picked.swatch, documentId),
      source: picked.source,
      ...(picked.object !== undefined && now >= 0
        ? { objectId: objectId(now, picked.object) }
        : {}),
    };
  }

  /** 一个颜色渲染出来看到的样子（`color.show`），`#rrggbb`。RGB 的不用问。 */
  private async showColor(documentId: string, color: AppColor): Promise<string> {
    const document = this.documents.get(documentId);
    if (!document) throw new Error(t.fonts.documentGone);
    const wire = wireColor(color, documentId);
    if (!wire || wire.space === 'rgb') return color.hex;
    const params: ColorShowParams = { docId: this.runningDocId(document), color: wire };
    const { rgb } = await this.transport.request<ColorShown>(METHOD.COLOR_SHOW, params);
    return rgbToHex(rgb);
  }

  /**
   * 把几个对象的填充（描边）改成一个颜色（`edit.setStyle`）。有原色的按原色写，别的文档的专色换成看到的颜色。
   */
  private setPaint(
    document: EngineDocument,
    ids: readonly string[],
    role: PaintRole,
    color: AppColor,
    feedback?: EditFeedback,
  ): void {
    const wire = wireColor(color, document.id);
    if (!wire) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    this.setStyle(document, ids, role === 'fill' ? { fill: wire } : { stroke: wire }, feedback);
  }

  /**
   * 改普通文字对象的字体、字号。界面上不先改：新字体的字形、宽度要引擎生成之后才知道，`doc.changed` 到了
   * 重画、重新取对象。只能叠加内容的页上原有的文字不发。
   */
  private setTextFont(
    document: EngineDocument,
    id: string,
    change: TextFontChange,
    feedback?: EditFeedback<TextFontResult>,
  ): void {
    const [target] = engineIds([id]);
    const page = pageOfObject(id);
    if (target === undefined || page === null) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    if (this.touchesFrozen(document, page, [id])) {
      feedback?.failed(this.frozenMessage(document, page, t.host.cannotEdit));
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        const result = await this.command<EditSetTextFontResult>(
          document,
          METHOD.EDIT_SET_TEXT_FONT,
          (docId, baseVersion) => {
            const params: EditSetTextFontParams = {
              docId,
              baseVersion,
              id: target,
              ...(change.font ? { font: { ...change.font } } : {}),
              ...(change.size !== undefined ? { size: change.size } : {}),
            };
            return params;
          },
        );
        feedback?.done?.({ font: result.font, size: result.size });
      },
      feedback,
      [page],
    );
  }

  /**
   * 拆开内容组（`edit.explodeForm`）。界面上不先改：拆出来的对象随 `doc.changed` 回来，列出来之后选中它们。
   * 页序号在这里换成页本身，排队等着的时候页挪了位置，选中的还是原来那一页上的。引擎拒绝（拆开后外观会变、是
   * 组件或识别出来的文字层、里面是空的或太多……，4004）时说的原因已经是写给用户看的话，原样交给
   * `feedback.failed`；只有“这一页只能添加内容”（3004）换成界面别处用的那一句（连添加都不行的页照引擎说的）。
   */
  private explodeForm(
    document: EngineDocument,
    id: string,
    feedback?: EditFeedback<{ count: number }>,
  ): void {
    const [target] = engineIds([id]);
    const index = pageOfObject(id);
    const page = index === null ? undefined : document.pages[index];
    if (target === undefined || index === null || !page) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    if (this.touchesFrozen(document, index, [id])) {
      feedback?.failed(this.frozenMessage(document, index, t.form.overlayOnly));
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        const result = await this.command<EditExplodeFormResult>(
          document,
          METHOD.EDIT_EXPLODE_FORM,
          (docId, baseVersion) => {
            const params: EditExplodeFormParams = { docId, baseVersion, id: target };
            return params;
          },
        ).catch((error: unknown) => {
          if (!isRpcError(error) || error.code !== ERROR_CODE.E_PAGE_OVERLAY_ONLY) throw error;
          // 连添加都不行的页原样交给 `reportEditFailure`：记下这一页，说引擎的原因
          if (isReadOnlyRefusal(error)) throw error;
          // 用户赶在后台的保真校验做完之前动了手：界面还不知道这一页只能添加内容的话，请引擎马上校验，提示条随结论出现
          const now = document.pages.indexOf(page);
          if (now >= 0 && !this.isOverlayOnly(document, now)) this.askFidelity(document, [page]);
          throw { ...error, message: t.form.overlayOnly };
        });
        const now = document.pages.indexOf(page);
        // 应答可能比 `doc.changed` 先到：内容组已经不在了，别让人在它身上再拆一次
        const exploded = objectId(now, target);
        this.patchObjects(
          document,
          new Map([[now, (objects) => objects.filter((object) => object.id !== exploded)]]),
        );
        this.selectPlacedObjects(document, now, result.ids);
        feedback?.done?.({ count: result.ids.length });
      },
      feedback,
      [index],
    );
  }

  /**
   * 解散组件（`comp.dissolve`）。和拆开内容组一样界面上不先改：拆出来的对象随 `doc.changed` 回来，列出来之后选中
   * 它们。选中的组件可能在几页上，结果只给对象编号，几页的时候问一下这几页现在的对象来认是哪一页的。引擎拒绝
   * （锁定、页面不能改……）时说的原因是写给用户看的话，原样交给 `feedback.failed`；只有“这一页只能添加内容”
   * （3004）换成界面别处用的那一句。
   */
  private dissolveComponents(
    document: EngineDocument,
    ids: readonly string[],
    feedback: EditFeedback<DissolveResult>,
  ): void {
    const targets = engineIds(ids);
    const indices = [...new Set(ids.flatMap((id) => pageOfObject(id) ?? []))];
    const pages = indices.flatMap((index) => document.pages[index] ?? []);
    if (targets.length === 0 || pages.length !== indices.length) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    for (const index of indices) {
      const here = ids.filter((id) => pageOfObject(id) === index);
      if (this.touchesFrozen(document, index, here)) {
        feedback.failed(this.frozenMessage(document, index, t.dissolve.overlayOnly));
        return;
      }
    }
    this.enqueue(
      document,
      [],
      async () => {
        const result = await this.command<CompDissolveResult>(
          document,
          METHOD.COMP_DISSOLVE,
          (docId, baseVersion) => {
            const params: CompDissolveParams = { docId, baseVersion, ids: targets };
            return params;
          },
        ).catch((error: unknown) => {
          if (!isRpcError(error) || error.code !== ERROR_CODE.E_PAGE_OVERLAY_ONLY) throw error;
          if (isReadOnlyRefusal(error)) throw error;
          const unknown = pages.filter((page) => {
            const now = document.pages.indexOf(page);
            return now >= 0 && !this.isOverlayOnly(document, now);
          });
          if (unknown.length > 0) this.askFidelity(document, unknown);
          throw { ...error, message: t.dissolve.overlayOnly };
        });
        const placed = await this.placedIds(document, pages, result.ids);
        // 应答可能比 `doc.changed` 先到：解散掉的组件已经不在了，别让人在它身上再做别的
        const asked = new Set(targets);
        const kept = new Set(placed);
        const gone = (object: PageObject) =>
          object.component !== undefined &&
          asked.has(engineIds([object.id])[0] ?? -1) &&
          !kept.has(object.id);
        this.patchObjects(
          document,
          new Map(
            pages.map((page) => [
              document.pages.indexOf(page),
              (objects: readonly PageObject[]) => objects.filter((object) => !gone(object)),
            ]),
          ),
        );
        this.selectWhenShown(document, placed);
        feedback.done?.({ dissolved: result.dissolved, keptWhole: result.keptWhole });
      },
      feedback,
      indices,
    );
  }

  /**
   * 结果里的对象编号换成界面 id：只动了一页时就是那一页上的；几页时问这几页现在的对象来认。问不到（引擎重启）时
   * 不认，做成的照样算做成了。
   */
  private async placedIds(
    document: EngineDocument,
    pages: readonly EnginePage[],
    created: readonly number[],
  ): Promise<readonly string[]> {
    const [only] = pages;
    if (pages.length === 1 && only) {
      const index = document.pages.indexOf(only);
      return index < 0 ? [] : created.map((engineId) => objectId(index, engineId));
    }
    const docId = document.docId;
    if (docId === null) return [];
    const wanted = new Set(created);
    const placed: string[] = [];
    try {
      for (const page of pages) {
        const summaries = await this.listObjects(docId, page.pageId);
        const index = document.pages.indexOf(page);
        if (index < 0) continue;
        for (const { id } of summaries) if (wanted.has(id)) placed.push(objectId(index, id));
      }
    } catch (error) {
      if (!isEngineRestarted(error)) console.error('取页面对象失败', error);
      return [];
    }
    return placed;
  }

  /**
   * 用一个形状剪切几个对象，或者去掉它们的剪切（`edit.setClip`）。界面上不先改：露出哪一块要引擎按页面内容算，
   * 改完随 `doc.changed` 回来。页序号和拆开内容组一样换成页本身。剪切时形状拿走了，应答可能比 `doc.changed` 先到，
   * 先从列表里去掉它；做完选中剪过的对象。引擎拒绝时说的原因（3005 等）是写给用户看的话，原样交给
   * `feedback.failed`；只有“这一页只能添加内容”（3004）换成界面别处用的那一句。
   */
  private setClip(
    document: EngineDocument,
    ids: readonly string[],
    shape: string | null,
    feedback?: EditFeedback<{ count: number }>,
  ): void {
    const all = shape === null ? ids : [...ids, shape];
    const targets = engineIds(ids);
    const [shapeTarget] = shape === null ? [] : engineIds([shape]);
    const index = all[0] === undefined ? null : pageOfObject(all[0]);
    const page = index === null ? undefined : document.pages[index];
    if (
      index === null ||
      !page ||
      targets.length !== ids.length ||
      (shape !== null && shapeTarget === undefined) ||
      all.some((id) => pageOfObject(id) !== index)
    ) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    if (this.touchesFrozen(document, index, all)) {
      feedback?.failed(this.frozenMessage(document, index, t.clip.overlayOnly));
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        await this.command(document, METHOD.EDIT_SET_CLIP, (docId, baseVersion) => {
          const params: EditSetClipParams = {
            docId,
            baseVersion,
            ids: targets,
            shape: shapeTarget ?? null,
          };
          return params;
        }).catch((error: unknown) => {
          if (!isRpcError(error) || error.code !== ERROR_CODE.E_PAGE_OVERLAY_ONLY) throw error;
          if (isReadOnlyRefusal(error)) throw error;
          const now = document.pages.indexOf(page);
          if (now >= 0 && !this.isOverlayOnly(document, now)) this.askFidelity(document, [page]);
          throw { ...error, message: t.clip.overlayOnly };
        });
        if (shapeTarget !== undefined) {
          const now = document.pages.indexOf(page);
          const removed = objectId(now, shapeTarget);
          this.patchObjects(
            document,
            new Map([[now, (objects) => objects.filter((object) => object.id !== removed)]]),
          );
          this.selectPlacedObjects(document, now, targets);
        }
        feedback?.done?.({ count: targets.length });
      },
      feedback,
      [index],
    );
  }

  // ---------- 编组、改名、锁定（《交互设计》2.1、5.2） ----------

  /**
   * 编组（`edit.group`）。界面上不先改：组的编号引擎给，组随对象列表回来。对象编号不变，选区留着就是整个组。
   */
  private groupObjects(
    document: EngineDocument,
    ids: readonly string[],
    feedback: EditFeedback<{ group: string }>,
  ): void {
    const found = this.onOnePage(document, ids);
    if (!found) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        const result = await this.command<EditGroupResult>(
          document,
          METHOD.EDIT_GROUP,
          (docId, baseVersion) => {
            const params: EditGroupParams = { docId, baseVersion, ids: found.targets };
            return params;
          },
        );
        feedback.done?.({ group: result.group });
      },
      feedback,
      [found.index],
    );
  }

  /** 取消编组（`edit.ungroup`）。几页上都有时一页一条命令。 */
  private ungroupObjects(
    document: EngineDocument,
    ids: readonly string[],
    feedback: EditFeedback,
  ): void {
    const pages = new Map<number, number[]>();
    for (const id of ids) {
      const page = pageOfObject(id);
      if (page === null) continue;
      pages.set(page, [...(pages.get(page) ?? []), ...engineIds([id])]);
    }
    if (pages.size === 0) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        for (const targets of pages.values()) {
          await this.command(document, METHOD.EDIT_UNGROUP, (docId, baseVersion) => {
            const params: EditUngroupParams = { docId, baseVersion, ids: targets };
            return params;
          });
        }
        feedback.done?.();
      },
      feedback,
      [...pages.keys()],
    );
  }

  /**
   * 改名、锁定、设不打印（`edit.setMeta`）。界面上先改（锁先变、名字先换），引擎不收时这一页按引擎的对象列表重新取，
   * 改回原样。编组按页编号和组编号给引擎。
   */
  private setMeta(
    document: EngineDocument,
    target: MetaTarget,
    patch: MetaPatch,
    feedback?: EditFeedback,
  ): void {
    let index: number;
    let subject: { ids: number[] } | { group: { pageId: number; id: string } };
    if ('ids' in target) {
      const found = this.onOnePage(document, target.ids);
      if (!found) {
        feedback?.failed(t.host.cannotEdit);
        return;
      }
      index = found.index;
      subject = { ids: found.targets };
    } else {
      const page = document.pages[target.group.page];
      if (!page) {
        feedback?.failed(t.host.cannotEdit);
        return;
      }
      index = target.group.page;
      subject = { group: { pageId: page.pageId, id: target.group.id } };
    }
    const change = metaPatcher(target, patch);
    this.patchObjects(document, new Map([[index, (objects) => objects.map(change)]]));
    this.enqueue(
      document,
      [index],
      async () => {
        await this.command(document, METHOD.EDIT_SET_META, (docId, baseVersion) => {
          const params: EditSetMetaParams = { docId, baseVersion, ...subject, ...patch };
          return params;
        });
        feedback?.done?.();
      },
      feedback,
    );
  }

  // ---------- 复制、粘贴（《交互设计》2.2、7） ----------

  /** 同一页上的几个对象：页序号、页、引擎编号。空的、不在同一页的、不是引擎对象的返回 null。 */
  private onOnePage(
    document: EngineDocument,
    ids: readonly string[],
  ): { index: number; page: EnginePage; targets: number[] } | null {
    const index = ids[0] === undefined ? null : pageOfObject(ids[0]);
    const page = index === null ? undefined : document.pages[index];
    const targets = engineIds(ids);
    if (index === null || !page || targets.length !== ids.length) return null;
    return ids.every((id) => pageOfObject(id) === index) ? { index, page, targets } : null;
  }

  /** 复制到引擎的剪贴板。排在修改的队列里：复制的是前面的修改做完之后的样子。 */
  private copyObjects(
    document: EngineDocument,
    ids: readonly string[],
    feedback: EditFeedback<CopiedObjects>,
  ): void {
    const found = this.onOnePage(document, ids);
    if (!found) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () =>
        feedback.done?.(await this.copy(document, found.page, found.targets)),
      ),
      feedback,
    );
  }

  /** 发 `clipboard.copy`，再把界面要的东西（外框、里面的字）凑齐。不改文档。 */
  private async copy(
    document: EngineDocument,
    page: EnginePage,
    targets: readonly number[],
  ): Promise<CopiedObjects> {
    const docId = document.docId;
    if (docId === null) {
      const restarting: RpcError = {
        code: ERROR_CODE.E_ENGINE_RESTARTED,
        message: '处理过程中引擎重启',
      };
      throw restarting;
    }
    const params: ClipboardCopyParams = { docId, ids: [...targets] };
    const info = await this.transport.request<ClipboardInfo>(METHOD.CLIPBOARD_COPY, params);
    const display = page.display ?? (await this.displayOf(document, page));
    return {
      token: info.token,
      count: info.count,
      bounds: display
        ? userBoxToPageRect(display, info.bounds)
        : { x: 0, y: 0, width: 0, height: 0 },
      pageKey: page.pageId,
      text: await this.copiedText(document, page, targets),
    };
  }

  /**
   * 复制的对象里的字（放进系统剪贴板的纯文字）：文字对象的向引擎现读，文本组件的字在参数里。从上到下（同一高度的
   * 从左到右），一个对象一行。读不出时当作没有字，不耽误复制。
   */
  private async copiedText(
    document: EngineDocument,
    page: EnginePage,
    targets: readonly number[],
  ): Promise<string> {
    const index = document.pages.indexOf(page);
    const wanted = new Set(targets);
    const objects = (
      this.store.getState().documents[document.id]?.snapshot.pages[index]?.objects ?? []
    ).filter((object) => wanted.has(engineIds([object.id])[0] ?? -1));
    const plain = engineIds(
      objects.filter((o) => o.type === 'text' && !o.ocrText).map((o) => o.id),
    );
    const read = new Map<string, string>();
    try {
      if (plain.length > 0 && document.docId !== null) {
        const params: ObjGetParams = { docId: document.docId, ids: plain, detail: 'text' };
        const details = await this.transport.request<ObjDetail[]>(METHOD.OBJ_GET, params);
        for (const { id, text } of details) if (text) read.set(objectId(index, id), text.content);
      }
    } catch (error) {
      if (!isEngineRestarted(error)) console.error('读复制的文字失败', error);
    }
    return objects
      .map((object) => ({
        box: object.bbox,
        text:
          object.component?.kind === 'text' ? object.component.values.content : read.get(object.id),
      }))
      .filter((each): each is { box: Rect; text: string } => Boolean(each.text))
      .sort((a, b) => a.box.y - b.box.y || a.box.x - b.box.x)
      .map((each) => each.text)
      .join('\n');
  }

  /**
   * 剪切：复制到引擎的剪贴板，复制成了再删，两步在队列里挨着。复制不成就什么也不删。删的做法和
   * {@link deleteObjects} 一样，只是复制成了之后才把对象从界面上去掉。
   */
  private cutObjects(
    document: EngineDocument,
    ids: readonly string[],
    withSeamGroup: boolean,
    feedback: CutFeedback,
  ): void {
    const found = this.onOnePage(document, ids);
    if (!found) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    if (this.touchesFrozen(document, found.index, ids)) {
      feedback.failed(this.frozenMessage(document, found.index, t.host.cannotEdit));
      return;
    }
    const { index, page, targets } = found;
    this.enqueue(
      document,
      [index],
      this.explicitly(document, async () => {
        feedback.copied(await this.copy(document, page, targets));
        const gone = new Set(targets);
        this.patchObjects(
          document,
          new Map([
            [
              document.pages.indexOf(page),
              (objects) => objects.filter((o) => !gone.has(engineIds([o.id])[0] ?? -1)),
            ],
          ]),
        );
        await this.sendDelete(document, targets, withSeamGroup).catch((error: unknown) => {
          // 整枚章删不掉的那一句：调用的人拿 `failed` 写状态栏，别换回引擎那一句（连添加都不行的页除外）
          if (
            withSeamGroup &&
            isRpcError(error) &&
            error.code === ERROR_CODE.E_PAGE_OVERLAY_ONLY &&
            !isReadOnlyRefusal(error)
          ) {
            throw { ...error, message: t.seam.deleteAllRefused };
          }
          throw error;
        });
        feedback.done();
      }),
      feedback,
      withSeamGroup ? [] : [index],
    );
  }

  /** 把引擎剪贴板里的对象粘到这一页（`edit.paste`），做完选中它们。页面不先改：长什么样要引擎画。 */
  private pasteObjects(
    document: EngineDocument,
    index: number,
    token: string,
    center: Point | null,
    feedback: EditFeedback<{ count: number }>,
  ): void {
    const page = document.pages[index];
    if (!page) {
      feedback.failed(t.host.pageNotReady);
      return;
    }
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () => {
        const back = center ? await this.userSpace(document, page) : null;
        const user = center && back ? applyMatrix(back, center.x, center.y) : null;
        const result = await this.command<EditPasteResult>(
          document,
          METHOD.EDIT_PASTE,
          (docId, baseVersion) => {
            const params: EditPasteParams = {
              docId,
              baseVersion,
              pageId: page.pageId,
              token,
              ...(user ? { at: [user.x, user.y] } : {}),
            };
            return params;
          },
        );
        this.selectPlacedObjects(document, document.pages.indexOf(page), result.ids);
        feedback.done?.({ count: result.ids.length });
      }),
      feedback,
      [index],
    );
  }

  /** 在同一页上复制一份（`edit.duplicate`），`offset` 换成 PDF 用户空间里的位移；做完选中新对象。 */
  private duplicateObjects(
    document: EngineDocument,
    ids: readonly string[],
    offset: Point,
    feedback: EditFeedback<{ count: number }>,
  ): void {
    const found = this.onOnePage(document, ids);
    if (!found) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    const { index, page, targets } = found;
    this.enqueue(
      document,
      [],
      async () => {
        const back = await this.userSpace(document, page);
        const from = applyMatrix(back, 0, 0);
        const to = applyMatrix(back, offset.x, offset.y);
        const result = await this.command<EditPasteResult>(
          document,
          METHOD.EDIT_DUPLICATE,
          (docId, baseVersion) => {
            const params: EditDuplicateParams = {
              docId,
              baseVersion,
              ids: targets,
              offset: [to.x - from.x, to.y - from.y],
            };
            return params;
          },
        );
        this.selectPlacedObjects(document, document.pages.indexOf(page), result.ids);
        feedback.done?.({ count: result.ids.length });
      },
      feedback,
      [index],
    );
  }

  /** 页面坐标换到 PDF 用户空间的矩阵；取不到这一页的旋转和可见区域时抛出 {@link t.host.pageNotReady}。 */
  private async userSpace(document: EngineDocument, page: EnginePage): Promise<Matrix> {
    const display = page.display ?? (await this.displayOf(document, page));
    const back = display && invertMatrix(display);
    if (!back) throw new Error(t.host.pageNotReady);
    return back;
  }

  /**
   * 系统剪贴板里别处来的图片：当图片置入。`comp.placeImage` 要左上角，按引擎算大小的办法估一个宽高（没写分辨率的
   * 按 150 dpi，比页面大的缩进页里），让图的中心落在 `center`、整张不出页面。
   */
  private pasteImage(
    document: EngineDocument,
    index: number,
    file: File,
    center: Point,
    feedback: EditFeedback,
  ): void {
    const page = document.pages[index];
    const size = this.store.getState().documents[document.id]?.snapshot.pages[index];
    if (!page || !size) {
      feedback.failed(t.host.pageNotReady);
      return;
    }
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () => {
        const data = await imageFileData(file);
        const at = imageTopLeft(center, data, size);
        const result = await this.command<CompPlaceResult>(
          document,
          METHOD.COMP_PLACE_IMAGE,
          (docId, baseVersion) => {
            const params: CompPlaceImageParams = {
              docId,
              baseVersion,
              pageId: page.pageId,
              at: [at.x, at.y],
              name: file.name,
              data,
            };
            return params;
          },
        );
        this.selectPlacedObject(document, document.pages.indexOf(page), result.compId);
        feedback.done?.();
      }),
      feedback,
      [index],
    );
  }

  /**
   * 读整张图和现在露出来的是哪一块（`obj.imageCrop`，裁剪对话框）。只读：不排进修改的队列（排进去会让后面的修改
   * 等着它），但先等调用时已经排着的修改都有了结果再问，读到的是改完的样子。
   */
  private async readImageCrop(documentId: string, id: string): Promise<ImageCropInfo> {
    const document = this.documents.get(documentId);
    const [target] = engineIds([id]);
    if (!document || target === undefined) throw new Error(t.host.cannotEdit);
    await document.queue;
    // 等的时候文档关掉了
    if (this.documents.get(documentId) !== document) throw new Error(t.host.cannotEdit);
    const docId = document.docId;
    if (docId === null) {
      const restarting: RpcError = {
        code: ERROR_CODE.E_ENGINE_RESTARTED,
        message: t.imageEdit.engineRestarting,
      };
      throw restarting;
    }
    const params: ObjImageCropParams = { docId, id: target };
    return this.transport.request<ImageCropInfo>(METHOD.OBJ_IMAGE_CROP, params);
  }

  /** 裁剪一张图（`edit.cropImage`）；`rect` 是 null 时恢复整张图。 */
  private cropImage(
    document: EngineDocument,
    id: string,
    rect: ImageCropInfo['rect'] | null,
    feedback?: EditFeedback,
  ): void {
    this.editImage(
      document,
      id,
      METHOD.EDIT_CROP_IMAGE,
      async (target) =>
        (docId, baseVersion): EditCropImageParams => ({ docId, baseVersion, id: target, rect }),
      feedback,
    );
  }

  /** 把一张图换成用户选的文件（`edit.replaceImage`）。文件的大小、读不读得出在发之前查。 */
  private replaceImage(
    document: EngineDocument,
    id: string,
    file: File,
    feedback?: EditFeedback,
  ): void {
    this.editImage(
      document,
      id,
      METHOD.EDIT_REPLACE_IMAGE,
      async (target) => {
        const data = await imageFileData(file);
        return (docId, baseVersion): EditReplaceImageParams => ({
          docId,
          baseVersion,
          id: target,
          name: file.name,
          data,
        });
      },
      feedback,
    );
  }

  /**
   * 裁剪、替换一张图。界面上不先改：改完的样子要引擎生成之后才知道，`doc.changed` 到了重画、重新取对象（编号、
   * 层级不变，选区不用动）。只能叠加内容的页上原有的图不发；引擎这时拒绝（3004）的话，请它马上校验这一页，
   * 原因换成界面的说法。
   */
  private editImage(
    document: EngineDocument,
    id: string,
    method: string,
    prepare: (target: number) => Promise<(docId: number, baseVersion: number) => unknown>,
    feedback?: EditFeedback,
  ): void {
    const [target] = engineIds([id]);
    const index = pageOfObject(id);
    const page = index === null ? undefined : document.pages[index];
    if (target === undefined || index === null || !page) {
      feedback?.failed(t.host.cannotEdit);
      return;
    }
    if (this.touchesFrozen(document, index, [id])) {
      feedback?.failed(this.frozenMessage(document, index, t.imageEdit.overlayOnly));
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        await this.command(document, method, await prepare(target)).catch((error: unknown) => {
          if (!isRpcError(error) || error.code !== ERROR_CODE.E_PAGE_OVERLAY_ONLY) throw error;
          if (isReadOnlyRefusal(error)) throw error;
          const now = document.pages.indexOf(page);
          if (now >= 0 && !this.isOverlayOnly(document, now)) this.askFidelity(document, [page]);
          throw { ...error, message: t.imageEdit.overlayOnly };
        });
        feedback?.done?.();
      },
      feedback,
      [index],
    );
  }

  private async readText(document: EngineDocument, id: string): Promise<TextInfo | null> {
    const [target] = engineIds([id]);
    const docId = document.docId;
    if (target === undefined || docId === null) return null;
    const params: ObjGetParams = { docId, ids: [target], detail: 'text' };
    const [detail] = await this.transport.request<ObjDetail[]>(METHOD.OBJ_GET, params);
    const text = detail?.text;
    if (!text) return null;
    return {
      content: text.content,
      font: text.font,
      size: text.size,
      editable: text.editable,
      ...(text.reason ? { reason: text.reason } : {}),
    };
  }

  /**
   * 读文字对象所在的一整行（`text.line`）。引擎给的包围盒是 PDF 用户空间里的，按这一页的显示矩阵换成页面坐标；
   * 对象编号换成界面的编号。引擎不认这个方法（老引擎）或者对象不是文字时请求会被拒绝，原样抛出，由调用的人退回
   * 只改一个对象。
   */
  private async readTextLine(document: EngineDocument, id: string): Promise<TextLineInfo | null> {
    const [target] = engineIds([id]);
    const index = pageOfObject(id);
    const page = index === null ? undefined : document.pages[index];
    const docId = document.docId;
    if (target === undefined || index === null || !page || docId === null) return null;
    const params: TextLineParams = { docId, id: target };
    const line = await this.transport.request<TextLineResult>(METHOD.TEXT_LINE, params);
    const display = page.display ?? (await this.displayOf(document, page));
    return {
      ids: line.ids.map((engineId) => objectId(index, engineId)),
      text: line.text,
      bounds: line.bounds && display ? userBoxToPageRect(display, line.bounds) : null,
      segments: line.segments.map((segment) => ({
        id: objectId(index, segment.id),
        start: segment.start,
        end: segment.end,
      })),
      ...(line.blocked ? { blocked: line.blocked } : {}),
    };
  }

  private async readStyle(document: EngineDocument, id: string): Promise<StyleInfo> {
    const [style] = await this.readStyles(document, [id]);
    return style ?? { fill: null, stroke: null };
  }

  /** 一次问几个对象的样子，结果和 `ids` 一样的先后。 */
  private async readStyles(
    document: EngineDocument,
    ids: readonly string[],
  ): Promise<readonly StyleInfo[]> {
    const targets = engineIds(ids);
    const docId = document.docId;
    if (targets.length === 0 || docId === null) return [];
    const params: ObjGetParams = { docId, ids: targets, detail: 'style' };
    const details = await this.transport.request<ObjDetail[]>(METHOD.OBJ_GET, params);
    return details.map(({ style }) => ({
      fill: style?.fill ? colorToHex(style.fill) : null,
      stroke: style?.stroke ? colorToHex(style.stroke) : null,
      ...(style?.lineWidth != null ? { lineWidth: style.lineWidth } : {}),
      ...(style?.dash != null ? { dash: style.dash } : {}),
      ...(style?.opacity != null ? { opacity: style.opacity } : {}),
      ...(style?.blendMode != null ? { blendMode: style.blendMode } : {}),
    }));
  }

  /** 改填充色。界面上不先改（画面是引擎画的），`doc.changed` 到了重画。 */
  private setFill(
    document: EngineDocument,
    ids: readonly string[],
    color: string,
    feedback?: EditFeedback,
  ): void {
    const fill = hexToColor(color);
    if (fill) this.setStyle(document, ids, { fill }, feedback);
  }

  /** 改路径的描边、线宽、线型、不透明度，或者去掉填充、描边。 */
  private setPathStyle(
    document: EngineDocument,
    ids: readonly string[],
    patch: PathStylePatch,
    feedback?: EditFeedback,
  ): void {
    if (!('stroke' in patch)) {
      this.setStyle(document, ids, patch, feedback);
      return;
    }
    const stroke = hexToColor(patch.stroke);
    if (stroke) this.setStyle(document, ids, { stroke }, feedback);
  }

  /**
   * 发一条 `edit.setStyle`（一次一样）。只能叠加内容的页上原有的对象不动：这时不发命令，有 `feedback` 的告诉它
   * 没做成。
   */
  private setStyle(
    document: EngineDocument,
    ids: readonly string[],
    change: Partial<Omit<EditSetStyleParams, 'docId' | 'baseVersion' | 'ids'>>,
    feedback?: EditFeedback,
  ): void {
    const targets = engineIds(ids);
    const pages = pagesOfObjects(ids);
    const frozenPage = pages.find((page) => this.touchesFrozen(document, page, ids));
    if (targets.length === 0 || frozenPage !== undefined) {
      feedback?.failed(this.frozenMessage(document, frozenPage ?? -1, t.host.cannotEdit));
      return;
    }
    this.enqueue(
      document,
      [],
      async () => {
        await this.command(document, METHOD.EDIT_SET_STYLE, (docId, baseVersion) => {
          const params: EditSetStyleParams = { docId, baseVersion, ids: targets, ...change };
          return params;
        });
        feedback?.done?.();
      },
      feedback,
      pages,
    );
  }

  /** 改图片印章、签名的不透明度。界面上不先改，`doc.changed` 到了重新取对象、重画。 */
  private setImageOpacity(document: EngineDocument, id: string, opacity: number): void {
    const targets = engineIds([id]);
    const page = pageOfObject(id);
    if (targets.length === 0 || page === null || this.touchesFrozen(document, page, [id])) return;
    this.enqueue(
      document,
      [],
      () =>
        this.command(document, METHOD.EDIT_SET_STYLE, (docId, baseVersion) => {
          const params: EditSetStyleParams = { docId, baseVersion, ids: targets, opacity };
          return params;
        }),
      undefined,
      [page],
    );
  }

  /**
   * 调整层级。只能叠加内容的页上一个也不发，新加的组件也一样：挪到原有对象下面就要重写原有的内容流。
   * 界面上不先改，引擎改了之后 `doc.changed` 到了重新取对象，新顺序随列表回来。
   * “上移一层”“置顶”这几条什么也没挪（引擎回的版本号没变）时状态栏说一句已经到头了。
   */
  private reorder(document: EngineDocument, ids: readonly string[], target: ZOrderTarget): void {
    const targets = engineIds(ids);
    if (targets.length === 0) return;
    const pages = pagesOfObjects(ids);
    if (pages.some((page) => this.isOverlayOnly(document, page))) return;
    this.enqueue(
      document,
      [],
      async () => {
        let base: number | undefined;
        const result = await this.command(document, METHOD.EDIT_Z_ORDER, (docId, baseVersion) => {
          base = baseVersion;
          const params: EditZOrderParams =
            typeof target === 'string'
              ? { docId, baseVersion, ids: targets, op: target }
              : { docId, baseVersion, ids: targets, op: 'index', index: target.index };
          return params;
        });
        if (result.version !== base || typeof target !== 'string') return;
        const top = target === 'front' || target === 'forward';
        this.store.getState().setStatusMessage(top ? t.zOrder.atTop : t.zOrder.atBottom);
      },
      undefined,
      pages,
    );
  }

  /**
   * 图层面板里拖进、拖出编组（`edit.regroup`）。页面不先改，组和层次随对象列表回来。进到组里时把选中的对象拿出了
   * 那一组，新的列表回来后进到它们现在在的那一层（不然选区在组外面，整个就出组了）。
   */
  private regroup(document: EngineDocument, move: RegroupMove, feedback: EditFeedback): void {
    const found = this.onOnePage(document, move.ids);
    if (!found) {
      feedback.failed(t.host.cannotEdit);
      return;
    }
    const before = this.store.getState().documents[document.id];
    const path = before ? scopeAfterRegroup(before, found.index, move) : null;
    this.enqueue(
      document,
      [],
      async () => {
        let result: EditResult;
        try {
          result = await this.command(document, METHOD.EDIT_REGROUP, (docId, baseVersion) => {
            const { from, into, index } = move;
            const params: EditRegroupParams = {
              docId,
              baseVersion,
              ids: found.targets,
              from,
              into,
              index,
            };
            return params;
          });
        } catch (error) {
          if (!isUnknownMethod(error, METHOD.EDIT_REGROUP)) throw error;
          this.missingMethods.add(METHOD.EDIT_REGROUP);
          this.say(t.grouping.regroupUnavailable, 'warning');
          return;
        }
        if (path !== null) {
          document.scopeWhenListed = { version: result.version, page: found.index, path };
          this.followMovedScope(document);
        }
        feedback.done?.();
      },
      feedback,
      [found.index],
    );
  }

  /** {@link EngineDocument.scopeWhenListed}：新的对象列表回来了就进到那一层。 */
  private followMovedScope(document: EngineDocument): void {
    const wanted = document.scopeWhenListed;
    if (!wanted || document.changedVersion < wanted.version) return;
    if (document.pages[wanted.page]?.loading !== 0) return;
    document.scopeWhenListed = null;
    const scope = wanted.path.length > 0 ? { page: wanted.page, ids: wanted.path } : null;
    this.store.getState().setGroupScope(document.id, scope);
  }

  /**
   * 改字。界面上不先改：新文字的样子（字体、宽度）要引擎生成之后才知道，`doc.changed` 到了重画、重新取对象。
   * `scope` 是 `line` 时改的是整行，做完选中这一行里的全部对象（有新加的，等它们都列出来再选）。
   * 有字换了字体时在状态栏上说一声，说是哪几个字、换成了什么（方案 5.2：字体替换要提示）。
   */
  private setText(document: EngineDocument, id: string, text: string, scope: TextScope): void {
    const [target] = engineIds([id]);
    const index = pageOfObject(id);
    if (target === undefined || index === null || this.touchesFrozen(document, index, [id])) return;
    const page = document.pages[index];
    this.enqueue(
      document,
      [],
      this.explicitly(document, async () => {
        const result = await this.command<EditSetTextResult>(
          document,
          METHOD.EDIT_SET_TEXT,
          (docId, baseVersion) => {
            const params: EditSetTextParams = {
              docId,
              baseVersion,
              id: target,
              text,
              ...(scope === 'line' ? { scope } : {}),
            };
            return params;
          },
        );
        // 等的时候页可能挪了位置、被删了
        const now = page ? document.pages.indexOf(page) : -1;
        if (scope === 'line') this.selectPlacedObjects(document, now, result.ids);
        const notice = await this.fontNotice(result);
        if (notice) this.store.getState().setStatusMessage(notice);
      }),
      undefined,
      [index],
    );
  }

  /**
   * 改字之后状态栏上的“字体已替换”。引擎说了是哪几个字（`substituted`）时写具体的（《交互设计》3.2：原字体缺少
   * “柒”字，这个字用了某某）；只说换了字体、没说哪几个字（老的）时写换成了什么。字体名写系统里的名字（和字符面板
   * 显示的一样，如“黑体”）；对不上、或者字体列表问不到，就写 PDF 里的名字。没换字体时返回 null。
   */
  private async fontNotice(result: EditSetTextResult): Promise<string | null> {
    if (!result.fontReplaced && !result.substituted) return null;
    const font = await this.fontDisplayName(result.substituteFont ?? result.font);
    const chars = result.substituted ?? '';
    return chars === ''
      ? format(t.properties.fontReplaced, { font })
      : substitutedSentence(chars, font);
  }

  /** 字体写给用户看的名字：对得上系统字体的写系统里的名字，对不上、或者字体列表问不到，写 PDF 里的名字。 */
  private async fontDisplayName(name: string): Promise<string> {
    const fonts = await this.systemFonts().catch((): readonly SystemFont[] => []);
    return matchPdfFont(name, fonts)?.font.family ?? stripSubsetPrefix(name);
  }

  /**
   * 单行编辑框停手时问一次改上去会怎样（`text.checkText`）。排着的修改做完再问；引擎没有这个方法（老引擎）时是
   * null，这一次运行里不再问。
   */
  private async checkText(
    documentId: string,
    document: EngineDocument,
    id: string,
    text: string,
    scope: TextScope,
  ): Promise<TextCheck | null> {
    const [target] = engineIds([id]);
    if (target === undefined || this.missingMethods.has(METHOD.TEXT_CHECK_TEXT)) return null;
    const docId = await this.idleDocId(documentId, document);
    const params: TextCheckTextParams = {
      docId,
      id: target,
      text,
      ...(scope === 'line' ? { scope } : {}),
    };
    const result = await this.askOptional<TextCheckTextResult>(METHOD.TEXT_CHECK_TEXT, params);
    if (!result) return null;
    return {
      substituted: result.substituted ?? '',
      font: result.substituteFont ? await this.fontDisplayName(result.substituteFont) : '',
      ...(result.blocked ? { blocked: result.blocked } : {}),
    };
  }

  /**
   * 撤销、重做、跳到某一步：做成以后，状态栏上还留着的上一条（“已解散…Ctrl+Z 撤销”）已经不是现在的样子，收掉。
   * 带按钮的（“打开文件夹”）和修改无关，留着；等结果的时候换上来的新话也留着。
   */
  private async dropSaid(step: () => Promise<EditResult>): Promise<EditResult> {
    const said = this.store.getState().statusMessage;
    const result = await step();
    const { statusMessage, setStatusMessage } = this.store.getState();
    if (said && !said.action && statusMessage === said) setStatusMessage(null);
    return result;
  }

  private stepHistory(document: EngineDocument, method: string): void {
    this.enqueue(document, [], async () => {
      try {
        await this.thenReread(document, () =>
          this.dropSaid(() =>
            this.command(document, method, (docId) => {
              const params: HistoryParams = { docId };
              return params;
            }),
          ),
        );
      } catch (error) {
        // 没有可撤销（或可重做）的操作：引擎借用“参数不合法”来报，这不算出错
        if (isRpcError(error) && error.code === ERROR_CODE.E_INVALID_ARGUMENT) return;
        throw error;
      }
    });
  }

  /**
   * 把一条修改排进这份文档的队列。`touched` 是界面上已经先改了的页：
   * 命令有结果之前，这几页晚到的对象列表先不用。`feedback` 是调用的人自己说明失败原因的回调：
   * 给了的话失败时交给它，不弹框。`writes` 是这条命令往上写的页：引擎说它连添加都不行时记下来（只有一页才记，
   * 几页时说不准是哪一页，请引擎逐页校验）。
   */
  private enqueue(
    document: EngineDocument,
    touched: readonly number[],
    task: () => Promise<unknown>,
    feedback?: Pick<EditFeedback, 'failed'>,
    writes: readonly number[] = touched,
  ): void {
    const pages = touched.flatMap((index) => document.pages[index] ?? []);
    const targets = writes.flatMap((index) => document.pages[index] ?? []);
    for (const page of pages) page.pendingEdits++;
    document.queue = document.queue.then(async () => {
      try {
        await task();
      } catch (error) {
        // 界面上先改的要撤回来：等会儿按引擎的对象列表重新取
        for (const page of pages) page.reloadAfterEdits = true;
        this.reportEditFailure(document, pages, error, feedback, targets);
      } finally {
        for (const page of pages) {
          page.pendingEdits--;
          if (page.pendingEdits > 0 || !page.reloadAfterEdits) continue;
          page.reloadAfterEdits = false;
          // 引擎重启过的话，这一页的记录已经换了新的，不用管旧的
          const index = document.pages.indexOf(page);
          if (index >= 0) void this.loadPage(document, index);
        }
      }
    });
  }

  /**
   * 发一条修改命令，记下新的版本号，返回应答。界面记的版本号落后时（`E_VERSION_CONFLICT`），
   * 问一下现在的版本再试一次（《接口协议》5.2）。
   */
  private async command<R extends EditResult = EditResult>(
    document: EngineDocument,
    method: string,
    params: (docId: number, baseVersion: number) => unknown,
  ): Promise<R> {
    for (let attempt = 0; ; attempt++) {
      const docId = document.docId;
      if (docId === null) {
        const restarting: RpcError = {
          code: ERROR_CODE.E_ENGINE_RESTARTED,
          message: '处理过程中引擎重启',
        };
        throw restarting;
      }
      try {
        const result = await this.transport.request<R>(method, params(docId, document.version));
        document.version = Math.max(document.version, result.version);
        return result;
      } catch (error) {
        const conflict = isRpcError(error) && error.code === ERROR_CODE.E_VERSION_CONFLICT;
        if (!conflict || attempt > 0 || document.docId !== docId) throw error;
        document.version = Math.max(document.version, (await this.snapshotOf(docId)).version);
      }
    }
  }

  private reportEditFailure(
    document: EngineDocument,
    touched: readonly EnginePage[],
    error: unknown,
    feedback?: Pick<EditFeedback, 'failed'>,
    writes: readonly EnginePage[] = touched,
  ): void {
    // 引擎重启另有提示，文档恢复后整份重新载入；调用的人要知道这一步没做成，好让控件退回原来的值
    if (isEngineRestarted(error)) {
      feedback?.failed(describeError(error));
      return;
    }
    if (isReadOnlyRefusal(error)) {
      this.reportReadOnly(document, writes, error, feedback);
      return;
    }
    // 权限不许（界面本该先拦住）：说引擎的那一句；明确的动作另外弹了密码框（`explicitly`）
    if (isPermissionRefusal(error)) {
      if (feedback) feedback.failed(error.message);
      else this.store.getState().setStatusMessage(error.message, 'warning');
      return;
    }
    if (isRpcError(error) && error.code === ERROR_CODE.E_PAGE_OVERLAY_ONLY) {
      // 用户赶在后台的保真校验做完之前动了手。不弹框：对象回到原处，这一页的提示条随校验结论出现。
      // 引擎拒绝时通常已经把结论推送过来了；万一界面还不知道，点名问一次。
      const unknown = touched.filter((page) => {
        const index = document.pages.indexOf(page);
        return index >= 0 && !this.isOverlayOnly(document, index);
      });
      if (unknown.length > 0) this.askFidelity(document, unknown);
      feedback?.failed(describeError(error));
      return;
    }
    // 调用的人自己说原因（状态栏、编辑框的提示）：不再弹框
    if (feedback) {
      feedback.failed(describeError(error));
      return;
    }
    console.error('修改命令失败', error);
    this.notify('error', format(t.host.editFailed, { reason: describeError(error) }));
  }

  /**
   * 引擎说连添加内容都不行（3004、`data.readOnly`）：入口本该先拦住，没拦住是这一页还没校验完就动了手。
   * 要让用户看到原因，并把这一页记成只能查看。几页里说不准是哪一页时请引擎都校验一遍。
   */
  private reportReadOnly(
    document: EngineDocument,
    writes: readonly EnginePage[],
    error: RpcError,
    feedback?: Pick<EditFeedback, 'failed'>,
  ): void {
    const [only] = writes;
    const index = writes.length === 1 && only ? document.pages.indexOf(only) : -1;
    let message = error.message;
    if (index >= 0) {
      this.setOverlayOnly(document, index, { reason: error.message, readOnly: true });
      message = pageReason([index], error.message);
    } else if (writes.length > 1) {
      this.askFidelity(
        document,
        writes.filter((page) => document.pages.includes(page)),
      );
    }
    if (feedback) feedback.failed(message);
    else this.store.getState().setStatusMessage(message, 'warning');
  }

  /** 明确的动作（双击改字、删除、复制粘贴、放组件……）：引擎按权限拒绝时弹权限密码框。错误照样往外抛。 */
  private explicitly(
    document: EngineDocument,
    task: () => Promise<unknown>,
  ): () => Promise<unknown> {
    return () => task().catch((error: unknown) => this.rethrowRefused(document.id, error));
  }

  /** 引擎按权限拒绝（界面本该先拦住）：弹权限密码框。 */
  private promptRefused(documentId: string, error: unknown): void {
    if (!isPermissionRefusal(error)) return;
    this.store.getState().requestPermission({ documentId, need: error.data.need });
  }

  private rethrowRefused(documentId: string, error: unknown): never {
    this.promptRefused(documentId, error);
    throw error;
  }

  /** 请引擎马上校验这几页；结论走 `fidelity.result`。 */
  private askFidelity(document: EngineDocument, pages: readonly EnginePage[]): void {
    if (document.docId === null) return;
    const params: FidelityCheckParams = {
      docId: document.docId,
      pageIds: pages.map((page) => page.pageId),
    };
    this.transport.request(METHOD.FIDELITY_CHECK, params).catch((error: unknown) => {
      if (!isEngineRestarted(error)) console.error('fidelity.check 失败', error);
    });
  }

  // ---------- 事件 ----------

  private onEvent(event: EngineEvent): void {
    switch (event.method) {
      case EVENT.DOC_CHANGED:
        this.onDocumentChanged(event.params as DocChanged);
        break;
      case EVENT.FIDELITY_RESULT:
        this.onFidelityResult(event.params as FidelityResult);
        break;
      case EVENT.DOC_SAVED:
        this.onDocumentSaved(event.params as DocSaved);
        break;
      case EVENT.ENGINE_RESTARTING:
        // 旧的 docId 全部作废，等 engine.restored 给新的（《接口协议》5.1）
        for (const document of this.documents.values()) document.docId = null;
        // 密码框后面记着的那一步按旧的对象编号、页：不能接着做了
        this.store.getState().dropPermissionResume();
        this.stopAutoCheck();
        break;
      case EVENT.ENGINE_RESTORED:
        void this.onRestored(event.params as EngineRestored);
        break;
      case EVENT.ENGINE_FAILED:
        // 不会再有 engine.restored 了：等着它的不用再等
        for (const document of this.documents.values()) this.releasePageWaiters(document, true);
        this.notify(
          'error',
          format(t.host.engineFailed, { reason: (event.params as EngineFailed).message }),
        );
        break;
      case EVENT.JOB_PROGRESS:
        this.onJobProgress(event.params as JobProgress);
        break;
      case EVENT.JOB_DONE: {
        const done = event.params as JobDone;
        const end: JobEnd = {
          kind: 'done',
          ...(done.optimized ? { optimized: done.optimized } : {}),
          ...(done.file === undefined ? {} : { file: done.file }),
        };
        const calibration = this.onJobEnded(done.jobId, end);
        // 校准页做完了说它自己的那一句
        if (calibration) {
          calibration.settle(end);
          break;
        }
        // 优化保存也说自己的：文件名在开始任务的返回里，还没返回的话由它接着说（`trackOptimize`）
        if (done.kind === 'optimize') {
          const optimization = this.optimizations.get(done.jobId);
          this.optimizations.delete(done.jobId);
          if (optimization) this.reportOptimized(optimization, done.optimized);
          break;
        }
        // 页数：有新文档的（批量生成、拆分）以打开的文档为准，打印是送进打印队列的页数，导出是写出的张数
        const message = format(jobWords(done.kind).done, {
          n: done.document?.pageCount ?? done.pages,
        });
        const info = done.document;
        if (!info) {
          // 打印、导出没有新文档：状态栏说一声就够了；写出了文件的（导出、打到文件）旁边带“打开文件夹”
          const file = done.kind === 'print' ? done.file : undefined;
          const text =
            file === undefined ? message : format(t.print.printedToFile, { file, n: done.pages });
          const action =
            done.kind === 'exportImages' || file !== undefined
              ? this.revealAction(done.jobId)
              : undefined;
          this.store.getState().setStatusMessage(text, undefined, action);
          break;
        }
        this.adopt(info).then(
          () => {
            // 拆分的新文档接着自动查一遍条码，状态栏上的话由检查来说；其余的说一声就够了
            if (done.kind === 'splitGrid') this.checkAfterSplit(info);
            else this.store.getState().setStatusMessage(message);
          },
          (error: unknown) =>
            this.notify('error', format(t.host.openFailed, { reason: describeError(error) })),
        );
        break;
      }
      case EVENT.JOB_FAILED: {
        const failed = event.params as JobFailed;
        const end: JobEnd = failed.cancelled
          ? { kind: 'cancelled' }
          : { kind: 'failed', message: failed.message };
        const calibration = this.onJobEnded(failed.jobId, end);
        calibration?.settle(end);
        this.optimizations.delete(failed.jobId);
        const words = jobWords(failed.kind);
        if (failed.cancelled) this.store.getState().setStatusMessage(words.cancelled);
        // 校准页的对话框还开着时原因由它显示，提示框会被它挡住
        else if (!calibration || calibration.watching.aborted) {
          this.notify('error', format(words.failed, { reason: failed.message }));
        }
        break;
      }
      default:
        break;
    }
  }

  /**
   * 文档变了（《接口协议》5.2）：记下新版本号；变了的页取一个新的修订号，画布据此重画。引擎给了画面变了的
   * 地方（`area`）的话一并记下，画布只重画那一块。这些页的对象列表界面上在用的话，重新取一份。
   */
  private onDocumentChanged(change: DocChanged): void {
    const document = this.find(change.docId);
    if (!document) return;
    document.version = Math.max(document.version, change.version);
    if (change.pages) this.applyPages(document, change.pages, change.version);
    else if (change.pagesChanged) void this.refetchPages(document, change.version);
    const repainted = new Map<number, { revision: number; rect: Rect | null }>();
    /** 已经没了的对象：和版本号一起换上，不等新的对象列表。等的话这段空档里还会去读、去改不在了的对象 */
    const gone = new Set<string>();
    for (const { pageId, added, removed, area } of change.changes) {
      const index = document.pages.findIndex((page) => page.pageId === pageId);
      if (index < 0) continue;
      // 一次跳了几步历史的话，同一个对象可能去掉了又回来：留给新的对象列表说
      for (const id of removed) if (!added.includes(id)) gone.add(objectId(index, id));
      const display = document.pages[index]!.display;
      const rect = area && display ? userBoxToPageRect(display, area) : null;
      repainted.set(index, { revision: ++this.revision, rect });
    }
    if (change.pagesChanged) {
      // 页面转了：显示矩阵作废，下面重新取对象时一起重新取（显示尺寸 applyPages 已经换好）
      for (const index of repainted.keys()) {
        const page = document.pages[index];
        if (page) page.display = null;
      }
    }
    this.mutate(document, (snapshot) => ({
      ...snapshot,
      version: document.version,
      dirty: true,
      pages: snapshot.pages.map((page) => {
        const next = repainted.get(page.index);
        if (!next) return page;
        const { damage: _previous, uncropped, rotate, cropBox, ...kept } = page;
        // 页面本身变过（裁剪、撤销、转页）的话，裁没裁过要重新认，旋转和可见区域下面重新取
        const same = change.pagesChanged
          ? kept
          : {
              ...kept,
              ...(uncropped ? { uncropped } : {}),
              ...(rotate === undefined ? {} : { rotate }),
              ...(cropBox === undefined ? {} : { cropBox }),
            };
        const rest = page.objects.some((object) => gone.has(object.id))
          ? { ...same, objects: page.objects.filter((object) => !gone.has(object.id)) }
          : same;
        return next.rect && page.revision !== undefined
          ? { ...rest, revision: next.revision, damage: { since: page.revision, rect: next.rect } }
          : { ...rest, revision: next.revision };
      }),
    }));
    for (const index of repainted.keys()) {
      const page = document.pages[index];
      if (page && (page.loaded || page.loading !== 0)) void this.loadPage(document, index);
    }
    const stale = [...repainted.keys()].filter(
      (index) => document.pages[index]?.ocrLayerVersion !== change.version,
    );
    this.store.getState().markOcrStale(document.id, stale);
    this.refreshHistory(document);
    for (const index of repainted.keys()) {
      const page = document.pages[index];
      if (page) document.repaintWatch?.add(page);
    }
    document.changedVersion = Math.max(document.changedVersion, change.version);
    this.releaseChangeWaiters(document);
  }

  /** `doc.changed` 说页面变了却没带页面列表（引擎取不出来）：自己问一遍。 */
  private async refetchPages(document: EngineDocument, version: number): Promise<void> {
    const docId = document.docId;
    if (docId === null) return;
    try {
      const params: DocSnapshotParams = { docId };
      const snapshot = await this.transport.request<DocSnapshot>(METHOD.DOC_SNAPSHOT, params);
      if (document.docId !== docId || this.documents.get(document.id) !== document) return;
      this.applyPages(document, snapshot.pages, Math.max(version, snapshot.version));
    } catch (error) {
      if (!isEngineRestarted(error)) console.error('取页面列表失败', error);
    }
  }

  /**
   * 页面本身变了（`doc.changed` 带着新的页面列表）：按页面编号把界面的页对上新的先后，删掉的页去掉，显示尺寸和
   * 保真校验状态换成新的。挪了位置的页换一个修订号（画布按位置缓存瓦片），上面对象的 id 跟着页序号换
   * （{@link objectId}）；按页序号记的别的状态由 store 换过来（`remapPages`）。多出来的页（撤销删页、重做插页）
   * 页面面板里选中它们（插页做完另外按结果选）。之后等这一版页面列表的放行。
   */
  private applyPages(document: EngineDocument, infos: readonly PageInfo[], version: number): void {
    if (version < document.pagesVersion) return;
    const ordered = [...infos].sort((a, b) => a.index - b.index);
    const records = new Map(document.pages.map((page, index) => [page.pageId, { page, index }]));
    /** 原来的页序号 → 现在的 */
    const moves = new Map<number, number>();
    ordered.forEach((info, index) => {
      const known = records.get(info.pageId);
      if (known) moves.set(known.index, index);
    });
    const renamed = (id: string): string | null => {
      const from = pageOfObject(id);
      if (from === null) return id;
      const to = moves.get(from);
      if (to === undefined) return null;
      return to === from ? id : objectId(to, engineIds([id])[0]!);
    };
    const previous = this.store.getState().documents[document.id]?.snapshot.pages ?? [];
    const pages = ordered.map((info, index): PageSnapshot => {
      const from = records.get(info.pageId)?.index;
      const old = from === undefined ? undefined : previous[from];
      // 引擎还没校验的话保留界面知道的结论
      const fidelity =
        info.fidelity === 'pending'
          ? old?.overlayOnly
            ? { overlayOnly: old.overlayOnly }
            : {}
          : overlayOnlyOf(info);
      if (!old) {
        return {
          index,
          key: info.pageId,
          width: info.width,
          height: info.height,
          objects: [],
          revision: ++this.revision,
          unlisted: true,
          ...fidelity,
        };
      }
      const { overlayOnly: _overlayOnly, ...rest } = old;
      const sized = { ...rest, width: info.width, height: info.height, ...fidelity };
      if (from === index) return sized;
      const { damage: _damage, ...moved } = sized;
      return {
        ...moved,
        index,
        revision: ++this.revision,
        objects: old.objects.map((object) => ({ ...object, id: renamed(object.id) ?? object.id })),
      };
    });
    document.pages = ordered.map(
      (info) => records.get(info.pageId)?.page ?? emptyPage(info.pageId),
    );
    if (document.selectWhenListed) {
      // 要选的对象所在的页删掉了一页，就一个也不选
      const moved = document.selectWhenListed.map(renamed);
      document.selectWhenListed = moved.every((id) => id !== null) ? moved : null;
    }
    const added = ordered.flatMap((info, index) => (records.has(info.pageId) ? [] : [index]));
    this.store
      .getState()
      .remapPages(document.id, pages, (index) => moves.get(index) ?? null, renamed);
    // 撤销删页：原来选中的顺延到了下一页上，改成选中找回来的那几页
    if (added.length > 0) this.store.getState().setPageSelection(document.id, added);
    this.noteChecked(document, ordered);
    document.pagesVersion = version;
    this.releasePageWaiters(document);
    const currentPage = this.store.getState().documents[document.id]?.currentPage ?? 0;
    this.ensureAround(document, currentPage);
    // 套打文档里插进来的页也要取（里面可能有字段）
    if (this.store.getState().documents[document.id]?.snapshot.pages.some(hasBackdrop)) {
      void this.loadRemaining(document);
    }
  }

  /**
   * 存好了：另存为之后路径和标题是新的。存的正是界面知道的最新一版时去掉“已修改”标记；存的时候又改过的话
   * 仍然算没保存。
   */
  private onDocumentSaved(saved: DocSaved): void {
    const document = this.find(saved.docId);
    if (!document) return;
    // 另存到了别处：现在开着的是那一份，原来的模板没有变。那里也可能是共享文件夹，再问一下主进程
    const moved = !samePath(saved.path, document.path);
    document.path = saved.path;
    if (moved) {
      this.store.getState().setTemplate(document.id, undefined);
      void this.refreshTemplates();
    }
    document.title = saved.title;
    document.draft = false;
    this.mutate(document, (snapshot) => ({
      ...snapshot,
      name: saved.title,
      dirty: document.version > saved.version,
    }));
  }

  /** 一页的保真校验有了结论（方案 2.3）。 */
  private onFidelityResult(result: FidelityResult): void {
    const document = this.find(result.docId);
    if (!document || result.status === 'pending') return;
    const index = document.pages.findIndex((page) => page.pageId === result.pageId);
    if (index < 0) return;
    this.setOverlayOnly(document, index, overlayOnlyOf(result).overlayOnly ?? null);
    this.store.getState().notePagesChecked(document.id, [result.pageId]);
  }

  /** 新引擎就绪了：按路径把手里的文档和新的 `docId` 对上，重新载入；对不上的关掉。 */
  private async onRestored(restored: EngineRestored): Promise<void> {
    // 重启期间弹出的密码框记着的那一步，同样按旧的编号
    this.store.getState().dropPermissionResume();
    const lost: string[] = [];
    let fromBackup = false;
    for (const document of [...this.documents.values()]) {
      const match = restored.docs.find((info) => samePath(info.path, document.path));
      if (!match) {
        lost.push(document.title);
        this.store.getState().closeDocument(document.id);
        continue;
      }
      try {
        const snapshot = await this.snapshotOf(match.docId);
        if (this.disposed || !this.documents.has(document.id)) continue;
        // 对象编号是新引擎重新分配的（《接口协议》5.1）：页面的记录全部换新，对象重新取，选区随之清空
        document.docId = match.docId;
        document.draft = match.draft === true;
        document.version = snapshot.version;
        const before = document.pages;
        document.pages = pagesOf(snapshot);
        this.carryGuides(document, before);
        document.pagesVersion = snapshot.version;
        document.restores++;
        this.releasePageWaiters(document, true);
        document.changedVersion = snapshot.version;
        document.tilted.clear();
        fromBackup ||= match.unsaved;
        const known = this.store.getState().documents[document.id]?.snapshot.pages ?? [];
        const blank = this.blankSnapshot(document.id, document.title, snapshot, match.unsaved);
        this.store.getState().updateSnapshot(document.id, {
          ...blank,
          // 问过的扫描页不再问（页序号没变）
          pages: blank.pages.map((page, i) => {
            const scan = known[i]?.scan;
            return scan ? { ...page, scan } : page;
          }),
        });
        this.store.getState().setProtection(document.id, match);
        this.store.getState().setTemplate(document.id, match.template);
        this.store.getState().setFormFields(document.id, match.formFields === true);
        // 还是同一次打开：说过的“标签可能不完整”不再说
        document.tagged = match.tagged === true;
        // 新引擎的页面编号重新来过，结论也重新记
        this.store.getState().notePagesChecked(document.id, null);
        this.noteChecked(document, snapshot.pages);
        // 新引擎的撤销栈是空的：旧的几步撤销不了了
        document.history = 'idle';
        this.store.getState().setHistory(document.id, [t.history.opened], 0);
        // 对象编号也是新的：隐藏、锁定的记录会对到别的对象上，清掉
        this.store.getState().clearHiddenAndLocked(document.id);
        // 专色这些的颜色编号是新引擎重新编的：记着的原色丢掉，颜色面板重新收集
        this.store.getState().dropNamedColors(document.id);
        const currentPage = this.store.getState().documents[document.id]?.currentPage ?? 0;
        this.ensureAround(document, currentPage);
        // 重启打断了问扫描页的话从头再问；页序号没变，问完的不用再问
        if (!this.store.getState().documents[document.id]?.ocrAuto?.checked) {
          void this.checkPageKinds(document);
        }
      } catch (error) {
        console.error('引擎重启后重新载入文档失败', error);
        lost.push(document.title);
        this.store.getState().closeDocument(document.id);
      }
    }
    if (this.disposed) return;
    this.pumpOcr();
    this.notify('info', fromBackup ? t.host.engineRestoredFromBackup : t.host.engineRestored);
    for (const name of lost) {
      this.notify('error', format(t.host.documentNotRestored, { name }));
    }
  }

  private notify(kind: HostNotice['kind'], message: string): void {
    for (const listener of this.noticeListeners) listener({ kind, message });
  }
}

function pagesOf(snapshot: DocSnapshot): EnginePage[] {
  return [...snapshot.pages]
    .sort((a, b) => a.index - b.index)
    .map((page) => emptyPage(page.pageId));
}

/** 还没取过任何东西的一页。 */
function emptyPage(pageId: number): EnginePage {
  return {
    pageId,
    display: null,
    loaded: false,
    loading: 0,
    pendingEdits: 0,
    reloadAfterEdits: false,
  };
}

/**
 * 引擎说的保真校验状态换成页面快照里的 `overlayOnly`：只有“只能叠加内容”时才有这一项。
 * 快照里的页面信息和 `fidelity.result` 事件字段名不同，都认。
 */
function overlayOnlyOf(
  page:
    | Pick<PageInfo, 'fidelity' | 'fidelityReason' | 'readOnly'>
    | Pick<FidelityResult, 'status' | 'reason' | 'readOnly'>,
): { overlayOnly?: NonNullable<PageSnapshot['overlayOnly']> } {
  const [status, reason] =
    'status' in page ? [page.status, page.reason] : [page.fidelity, page.fidelityReason];
  if (status !== 'overlayOnly') return {};
  return {
    overlayOnly: { reason: reason ?? '', ...(page.readOnly ? { readOnly: true as const } : {}) },
  };
}

/** 查询的应答里这个页编号现在是第几页；不是这次问的页、或者问的时候删掉了的是 -1。 */
function indexNow(document: EngineDocument, asked: readonly EnginePage[], pageId: number): number {
  const page = asked.find((candidate) => candidate.pageId === pageId);
  return page ? document.pages.indexOf(page) : -1;
}

/** 这几个对象在哪几页上（页序号，不重复）。 */
function pagesOfObjects(ids: readonly string[]): number[] {
  return [...new Set(ids.flatMap((id) => pageOfObject(id) ?? []))];
}

/** 2006：作者的权限不许（方案 9.4），`message` 是写给用户看的，`data.need` 是缺哪一种。 */
type PermissionRefusal = RpcError & { readonly data: { readonly need: PermissionNeed } };

function isPermissionRefusal(error: unknown): error is PermissionRefusal {
  if (!isRpcError(error) || error.code !== ERROR_CODE.E_PERMISSION_DENIED) return false;
  const data = error.data;
  return (
    typeof data === 'object' &&
    data !== null &&
    !Array.isArray(data) &&
    typeof data.need === 'string'
  );
}

/** 3004 带着 `data.readOnly`：这一页连添加内容都不行，`message` 是写给用户看的原因（《接口协议》12.3）。 */
type ReadOnlyRefusal = RpcError & { readonly data: { readonly readOnly: true } };

function isReadOnlyRefusal(error: unknown): error is ReadOnlyRefusal {
  if (!isRpcError(error) || error.code !== ERROR_CODE.E_PAGE_OVERLAY_ONLY) return false;
  const data = error.data;
  return (
    typeof data === 'object' && data !== null && !Array.isArray(data) && data.readOnly === true
  );
}

/** 引擎不认识这个方法（界面有了、引擎还没做）：`E_PROTOCOL`，`data.detail` 是“未知方法 X”。 */
function isUnknownMethod(error: unknown, method: string): boolean {
  if (!isRpcError(error) || error.code !== ERROR_CODE.E_PROTOCOL) return false;
  const data = error.data;
  return (
    typeof data === 'object' &&
    data !== null &&
    !Array.isArray(data) &&
    data.detail === `未知方法 ${method}`
  );
}

const OBJECT_TYPES: Record<ObjectKind, ObjectType> = {
  text: 'text',
  path: 'path',
  image: 'image',
  shading: 'shading',
  form: 'form',
  unknown: 'other',
};

/**
 * 优化保存开始不了时弹的话。已签名、加密之类的拒绝本身说得清楚，原样说（已签名的用界面自己那一句）；别的前面加
 * “没能优化保存”。
 */
function optimizeFailure(error: unknown): string {
  if (isRpcError(error)) {
    if (error.code === ERROR_CODE.E_SIGNED_FULL_SAVE) return t.optimize.signed;
    if (error.code === ERROR_CODE.E_UNSUPPORTED) return error.message;
  }
  return format(t.optimize.failed, { reason: describeError(error) });
}

/**
 * 引擎报“参数不合法”（`E_COMP_INVALID`，5001）时，是哪个参数、为什么写在 `data.checks[0].message` 里：
 * 换成它作为这个错误的说明，别的原样。盖骑缝章盖不成时，对话框把这句话写给用户看。
 */
function withCheckMessage(error: unknown): unknown {
  if (!isRpcError(error) || error.code !== ERROR_CODE.E_COMP_INVALID) return error;
  const data = error.data;
  const checks =
    typeof data === 'object' && data !== null && !Array.isArray(data) ? data.checks : null;
  const first = Array.isArray(checks) ? checks[0] : null;
  const message =
    typeof first === 'object' && first !== null && !Array.isArray(first) ? first.message : null;
  return typeof message === 'string' && message !== '' ? { ...error, message } : error;
}

/**
 * 粘贴图片时 `comp.placeImage` 要的左上角（页面坐标）：按引擎算大小的办法估出宽高（没写分辨率的按 150 dpi，
 * 比页面大的缩进页里），让图的中心落在 `center`、整张不出页面。读不出像素尺寸时左上角就放在 `center`。
 */
function imageTopLeft(center: Point, data: string, page: Size): Point {
  const pixels = imageSizeOfBase64(data);
  if (!pixels) return center;
  const natural = { width: (pixels.width * 72) / 150, height: (pixels.height * 72) / 150 };
  const scale = Math.min(1, page.width / natural.width, page.height / natural.height);
  const width = natural.width * scale;
  const height = natural.height * scale;
  const clamp = (value: number, max: number) => Math.min(Math.max(value, 0), Math.max(max, 0));
  return {
    x: clamp(center.x - width / 2, page.width - width),
    y: clamp(center.y - height / 2, page.height - height),
  };
}

/** 引擎的对象摘要换成界面的对象：包围盒从 PDF 用户空间换到页面坐标。 */
function toPageObject(page: number, summary: ObjectSummary, display: Matrix): PageObject {
  const comp = summary.comp && isPlaceable(summary.comp.type) ? summary.comp : null;
  const kind = comp?.type as PlaceableComponent | undefined;
  const type = kind ? 'component' : OBJECT_TYPES[summary.kind];
  // 引擎给不出包围盒的对象在画布上没有位置，只能从图层面板里选
  const pickable = summary.pickable && Boolean(summary.bbox);
  return {
    id: objectId(page, summary.id),
    type,
    name: summary.backdrop
      ? t.overlay.backdropName
      : summary.ocrText
        ? t.ocr.layerName
        : summary.image?.name ||
          (kind ? componentTitle(kind, comp!.params) : `${t.objectTypes[type]} ${summary.id}`),
    bbox: summary.bbox
      ? userBoxToPageRect(display, summary.bbox)
      : { x: 0, y: 0, width: 0, height: 0 },
    ...(summary.locked ? { locked: true } : {}),
    ...(summary.tilted ? { tilted: true } : {}),
    ...(summary.name ? { customName: summary.name } : {}),
    ...(summary.groups?.length ? { groups: summary.groups.map((group) => ({ ...group })) } : {}),
    ...(pickable ? {} : { pickable: false }),
    ...(kind && comp
      ? {
          component: {
            kind,
            values: { ...comp.params },
            ...(comp.substituted ? { substituted: { ...comp.substituted } } : {}),
            ...(comp.box ? { box: { ...comp.box } } : {}),
            ...(comp.field ? { field: { ...comp.field } } : {}),
            ...(comp.modified ? { modified: true } : {}),
            ...(comp.tooNew ? { tooNew: true } : {}),
          },
        }
      : {}),
    ...(summary.image ? { image: summary.image } : {}),
    ...(summary.cropped ? { cropped: true } : {}),
    ...(summary.clipped ? { clipped: true } : {}),
    ...(summary.outset ? { outset: summary.outset } : {}),
    ...(summary.added ? { added: true } : {}),
    ...(summary.ocrText ? { ocrText: true } : {}),
    ...(summary.backdrop ? { backdrop: true } : {}),
    ...(summary.layer ? { layer: summary.layer } : {}),
    ...(summary.noPrint ? { noPrint: true } : {}),
  };
}

/** 协议里的 RGB 颜色（分量 0–1）换成 `#rrggbb`。 */
function colorToHex(color: Color): string {
  const hex = (c: number | undefined) =>
    Math.round(Math.min(1, Math.max(0, c ?? 0)) * 255)
      .toString(16)
      .padStart(2, '0');
  const [r, g, b] = color.components;
  return `#${hex(r)}${hex(g)}${hex(b)}`;
}

/** `#rrggbb` 换成协议里的 RGB 颜色；写错了返回 null。 */
function hexToColor(hex: string): Color | null {
  const match = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex);
  if (!match) return null;
  return {
    space: 'rgb',
    components: match.slice(1, 4).map((part) => parseInt(part, 16) / 255),
  };
}

/** Windows 的路径不分大小写，斜杠方向也可能不同。 */
function samePath(a: string, b: string): boolean {
  const normalize = (path: string) => path.replace(/\//g, '\\').toLowerCase();
  return normalize(a) === normalize(b);
}
