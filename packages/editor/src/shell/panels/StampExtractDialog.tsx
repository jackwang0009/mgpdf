import { useDeferredValue, useEffect, useId, useMemo, useRef, useState } from 'react';
import type {
  DragEvent as ReactDragEvent,
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
} from 'react';
import { IMAGE_FILE_ACCEPT } from '../../document/imageFile';
import { decodeBlob, drawPixels, encodePng } from '../../document/pixelImage';
import type { DecodedImage } from '../../document/pixelImage';
import {
  DEFAULT_STAMP_EXTRACT_OPTIONS,
  extractStamp,
  flattenIllumination,
} from '../../document/stampExtract';
import type {
  FlatImage,
  PixelImage,
  StampColorMode,
  StampExtraction,
  StampInk,
  StampInkChoice,
} from '../../document/stampExtract';
import {
  REGION_MAX_SIDE,
  SOURCE_THUMBNAIL_SIZE,
  boxFromPoints,
  boxPageRect,
  boxPixelRect,
  centeredBox,
  checkSourceFile,
  clampPoint,
  dataUrlToBlob,
  isRegionTooLarge,
  isUsableBox,
  moveBox,
  regionDpi,
  resizeBox,
  stripExtension,
} from '../../document/stampSource';
import type { BoxHandle, NormalBox } from '../../document/stampSource';
import { describeError } from '../../engine/transport';
import type { Point } from '../../geometry';
import { format, t } from '../../i18n';
import { editorStore, useEditorStore } from '../../store/editorStore';
import { documentRestriction, permitted } from '../../store/pageAccess';
import { useEditorHost } from '../editorHost';
import type { StampEntry, StampKind, StampLibrary } from '../editorHost';
import { PagePager } from '../PagePager';
import { useModalDialog } from '../useModalDialog';

type SourceKind = 'file' | 'page';
type Background = 'checker' | 'white';

/** 左边框选用的图：文件的原图，或者页面的缩略图（页面来源还带着这一页的大小，换算 pt 用）。 */
interface Source {
  readonly image: DecodedImage;
  readonly page?: { readonly index: number; readonly width: number; readonly height: number };
}

/** 取回来、已经抹平光照的那一块像素：滑块、颜色一变就用它重新算。 */
interface Region {
  readonly pixels: PixelImage;
  readonly flat: FlatImage;
  /** 是从哪张图的哪个框取的：都没变就不必再取 */
  readonly source: Source;
  readonly box: NormalBox;
}

type Drag =
  | { readonly kind: 'draw'; readonly anchor: Point; readonly previous: NormalBox | null }
  | { readonly kind: 'move'; readonly start: Point; readonly origin: NormalBox }
  | {
      readonly kind: 'resize';
      readonly handle: BoxHandle;
      readonly start: Point;
      readonly origin: NormalBox;
    };

/** 从识别面板进来时一开始的样子：来源是当前文档的 `page` 页，框已经放在印章上，颜色选好。 */
export interface StampExtractPreset {
  readonly page: number;
  readonly box: NormalBox;
  readonly ink: StampInkChoice;
}

const INK_CHOICES: readonly StampInkChoice[] = ['auto', 'red', 'blue', 'black'];
const HANDLES: readonly BoxHandle[] = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'];
/** 方向键一次挪多少（图的比例），按住 Shift 挪得多些。 */
const NUDGE = 0.01;
const NUDGE_BIG = 0.05;
/** 停手之后过多久才去取高分辨率的那一块（毫秒）：拖动、连按方向键时不取。 */
const FETCH_DELAY_MS = 200;
/** 用键盘放出来的第一个框占短边的比例。 */
const FIRST_BOX_SHARE = 0.6;

function clampInt(value: number, low: number, high: number): number {
  return Math.min(high, Math.max(low, value));
}

function inkName(ink: StampInk): string {
  return ink === 'red'
    ? t.stampExtract.inkRed
    : ink === 'blue'
      ? t.stampExtract.inkBlue
      : t.stampExtract.inkBlack;
}

function inkChoiceLabel(choice: StampInkChoice): string {
  return choice === 'auto'
    ? t.stampExtract.colorAuto
    : choice === 'red'
      ? t.stampExtract.colorRed
      : choice === 'blue'
        ? t.stampExtract.colorBlue
        : t.stampExtract.colorBlack;
}

/**
 * 「提取印章」对话框（方案 11.6）：从照片、扫描图或当前文档的一页里框出印章，按颜色把印迹分出来、去掉纸和压在
 * 下面的字，看预览、调强度，存进印章库（透明背景的 PNG）。盖在印章库对话框上面，存好或取消后回到它。
 * 分离颜色、去杂点、裁边在界面里算（`stampExtract.ts`），页面来源的高清图向宿主要（`renderRegion`）。
 * 存的时候不能关；存不成就留着，把原因写在底部。`preset` 只定一开始的样子，之后照常调。
 */
export function StampExtractDialog({
  kind,
  library,
  documentId,
  preset,
  onSaved,
  onClose,
}: {
  readonly kind: StampKind;
  readonly library: StampLibrary;
  /** 现在活动的文档，没有时为 null；来源可以选它的页面 */
  readonly documentId: string | null;
  readonly preset?: StampExtractPreset | undefined;
  /** 存进印章库之后、对话框关闭之前，参数是库里的那一条 */
  readonly onSaved: (entry: StampEntry) => void;
  readonly onClose: () => void;
}) {
  const host = useEditorHost();
  const pages = useEditorStore((s) =>
    documentId === null ? undefined : s.documents[documentId]?.snapshot.pages,
  );
  const currentPage = useEditorStore((s) =>
    documentId === null ? 0 : (s.documents[documentId]?.currentPage ?? 0),
  );
  // 作者不许复制的文档：页面上的图取不出来，默认选图片文件
  const copyRestricted = useEditorStore(
    (s) => documentId !== null && documentRestriction(s.documents[documentId], 'copy') !== null,
  );
  const pageCount = pages?.length ?? 0;
  const pageAvailable =
    documentId !== null &&
    pageCount > 0 &&
    host?.renderRegion !== undefined &&
    host.pageThumbnail !== undefined &&
    host.documentEditor(documentId) !== undefined;

  const dialog = useRef<HTMLDialogElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const boxNode = useRef<HTMLDivElement>(null);
  const sourceCanvas = useRef<HTMLCanvasElement>(null);
  const previewCanvas = useRef<HTMLCanvasElement>(null);
  const ids = useId();

  const [sourceKind, setSourceKind] = useState<SourceKind>(
    pageAvailable && !copyRestricted ? 'page' : 'file',
  );
  const [file, setFile] = useState<{ readonly name: string; readonly image: DecodedImage } | null>(
    null,
  );
  const [fileProblem, setFileProblem] = useState<string | null>(null);
  const [pageIndex, setPageIndex] = useState(() =>
    clampInt(preset?.page ?? currentPage, 0, Math.max(0, pageCount - 1)),
  );
  const [pageSource, setPageSource] = useState<{
    readonly index: number;
    readonly image: DecodedImage;
  } | null>(null);
  const [pageLoading, setPageLoading] = useState(false);
  const [pageProblem, setPageProblem] = useState<string | null>(null);
  // 预先放好的框是照页面放的：来源不是页面（取不了页面、不许复制）时不放
  const [box, setBox] = useState<NormalBox | null>(() =>
    preset && pageAvailable && !copyRestricted ? preset.box : null,
  );
  const [dragging, setDragging] = useState(false);
  const [region, setRegion] = useState<Region | null>(null);
  const [regionBusy, setRegionBusy] = useState(false);
  const [regionProblem, setRegionProblem] = useState<string | null>(null);
  const [ink, setInk] = useState<StampInkChoice>(
    preset?.ink ?? (kind === 'signature' ? 'black' : DEFAULT_STAMP_EXTRACT_OPTIONS.ink),
  );
  const [strength, setStrength] = useState(DEFAULT_STAMP_EXTRACT_OPTIONS.strength);
  const [despeckle, setDespeckle] = useState(DEFAULT_STAMP_EXTRACT_OPTIONS.despeckle);
  const [colorMode, setColorMode] = useState<StampColorMode>(
    DEFAULT_STAMP_EXTRACT_OPTIONS.colorMode,
  );
  const [background, setBackground] = useState<Background>('checker');
  /** 用户自己填的名称；没填过（null）就用默认的 */
  const [typedName, setTypedName] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const drag = useRef<Drag | null>(null);
  /** 选文件是异步的（检查、解码）：只认最后选的那一次 */
  const fileTurn = useRef(0);
  /** 取高分辨率的一块是异步的：框、来源变了，在途的结果作废 */
  const regionTurn = useRef(0);
  /** 现在拿着的那一块（和 `region` 一样），给取图的 effect 看要不要重新取 */
  const heldRegion = useRef<Region | null>(null);
  /** 下一次框有了，把焦点给它（用键盘放出框之后接着用方向键） */
  const focusBox = useRef(false);

  // 存的时候对话框不能关
  useModalDialog(dialog, busy);

  // 文档关了（引擎重启后没能重新载入）：页面来源没有了，回到图片文件
  useEffect(() => {
    if (!pageAvailable && sourceKind === 'page') setSourceKind('file');
  }, [pageAvailable, sourceKind]);

  // 换掉的图、关掉对话框时释放
  useEffect(() => () => file?.image.close(), [file]);
  useEffect(() => () => pageSource?.image.close(), [pageSource]);

  // 页面来源：取这一页的缩略图给左边框选
  useEffect(() => {
    if (sourceKind !== 'page' || !pageAvailable || documentId === null) return undefined;
    let current = true;
    setPageLoading(true);
    setPageProblem(null);
    void (async () => {
      try {
        const url = await host?.pageThumbnail?.(
          documentId,
          pageIndex,
          SOURCE_THUMBNAIL_SIZE,
          SOURCE_THUMBNAIL_SIZE,
        );
        if (!url) throw new Error(t.stampExtract.pageFailed);
        const image = await decodeBlob(dataUrlToBlob(url));
        if (current) setPageSource({ index: pageIndex, image });
        else image.close();
      } catch (error) {
        if (current) {
          setPageSource(null);
          setPageProblem(describeError(error));
        }
      } finally {
        if (current) setPageLoading(false);
      }
    })();
    return () => {
      current = false;
    };
  }, [sourceKind, pageAvailable, host, documentId, pageIndex]);

  const pageSize = pages?.[pageIndex];
  const pageWidth = pageSize?.width;
  const pageHeight = pageSize?.height;
  const source = useMemo<Source | null>(() => {
    if (sourceKind === 'file') return file ? { image: file.image } : null;
    if (pageSource?.index !== pageIndex || pageWidth === undefined || pageHeight === undefined) {
      return null;
    }
    return {
      image: pageSource.image,
      page: { index: pageIndex, width: pageWidth, height: pageHeight },
    };
  }, [sourceKind, file, pageSource, pageIndex, pageWidth, pageHeight]);

  // 左边的图
  useEffect(() => {
    const canvas = sourceCanvas.current;
    if (canvas && source) source.image.drawTo(canvas, SOURCE_THUMBNAIL_SIZE);
  }, [source]);

  // 框定了、停手 200 ms 之后取高分辨率的一块：页面向宿主要，文件从原图上裁。拖的时候不取，在途的作废
  useEffect(() => {
    const turn = ++regionTurn.current;
    const hold = (next: Region | null) => {
      heldRegion.current = next;
      setRegion(next);
    };
    if (!source || !box || !isUsableBox(box)) {
      hold(null);
      setRegionBusy(false);
      setRegionProblem(null);
      return undefined;
    }
    if (dragging) return undefined;
    // 按下又松开、框没有变（在框外只点了一下）：手上的就是这一块，不再取一遍
    if (heldRegion.current?.source === source && heldRegion.current.box === box) {
      setRegionBusy(false);
      return undefined;
    }
    setRegionBusy(true);
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          let pixels: PixelImage;
          if (source.page) {
            if (!host?.renderRegion || documentId === null)
              throw new Error(t.stampExtract.pageFailed);
            const rect = boxPageRect(box, source.page.width, source.page.height);
            const dpi = regionDpi(rect);
            // 引擎也会拒绝，但它只能说“请调低分辨率”，这里没有分辨率可调，要说怎么办
            if (isRegionTooLarge(rect, dpi)) throw new Error(t.stampExtract.regionTooLarge);
            const shot = await host.renderRegion(documentId, source.page.index, rect, dpi);
            // 等的时候框又动了：这张图用不上，不必解码
            if (turn !== regionTurn.current) return;
            const decoded = await decodeBlob(dataUrlToBlob(shot.dataUrl));
            try {
              pixels = decoded.pixels(null, REGION_MAX_SIDE);
            } finally {
              decoded.close();
            }
          } else {
            const { width, height } = source.image;
            pixels = source.image.pixels(boxPixelRect(box, width, height), REGION_MAX_SIDE);
          }
          if (turn !== regionTurn.current) return;
          hold({ pixels, flat: flattenIllumination(pixels), source, box });
          setRegionProblem(null);
        } catch (error) {
          if (turn === regionTurn.current) {
            hold(null);
            setRegionProblem(describeError(error));
          }
        } finally {
          if (turn === regionTurn.current) setRegionBusy(false);
        }
      })();
    }, FETCH_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [source, box, dragging, host, documentId]);

  // 预览：滑块拖得快、算得慢时，React 只算最新的那个强度（中间的跳过）
  const deferredStrength = useDeferredValue(strength);
  const result = useMemo<StampExtraction | null>(
    () =>
      region
        ? extractStamp(
            region.pixels,
            { ink, strength: deferredStrength, despeckle, colorMode },
            region.flat,
          )
        : null,
    [region, ink, deferredStrength, despeckle, colorMode],
  );
  useEffect(() => {
    const canvas = previewCanvas.current;
    if (canvas && result) drawPixels(canvas, result);
  }, [result]);

  useEffect(() => {
    if (box && focusBox.current) {
      focusBox.current = false;
      boxNode.current?.focus();
    }
  }, [box]);

  const defaultName =
    sourceKind === 'file' && file
      ? stripExtension(file.name)
      : kind === 'signature'
        ? t.stampExtract.defaultSignature
        : t.stampExtract.defaultSeal;
  const name = typedName ?? defaultName;
  const title = kind === 'signature' ? t.stampExtract.titleSignature : t.stampExtract.title;
  const ready = result !== null && !busy;

  async function loadFile(chosen: File) {
    if (busy) return;
    const turn = ++fileTurn.current;
    setFileProblem(null);
    try {
      await checkSourceFile(chosen);
      const image = await decodeBlob(chosen);
      if (turn !== fileTurn.current) {
        image.close();
        return;
      }
      setFile({ name: chosen.name, image });
      setSourceKind('file');
      setBox(null);
      setTypedName(null);
    } catch (error) {
      if (turn === fileTurn.current) setFileProblem(describeError(error));
    }
  }

  function pointFrom(event: ReactPointerEvent<HTMLDivElement>): Point | null {
    const node = stage.current;
    if (!node) return null;
    const rect = node.getBoundingClientRect();
    if (!(rect.width > 0 && rect.height > 0)) return null;
    return {
      x: (event.clientX - rect.left) / rect.width,
      y: (event.clientY - rect.top) / rect.height,
    };
  }

  function onPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0 || busy) return;
    const point = pointFrom(event);
    if (!point) return;
    const target = event.target as HTMLElement;
    const handleName = target.closest<HTMLElement>('[data-handle]')?.dataset.handle;
    const handle = HANDLES.find((name) => name === handleName);
    if (box && handle) drag.current = { kind: 'resize', handle, start: point, origin: box };
    else if (box && target.closest('.mg-extract-box')) {
      drag.current = { kind: 'move', start: point, origin: box };
    } else drag.current = { kind: 'draw', anchor: clampPoint(point), previous: box };
    event.currentTarget.setPointerCapture?.(event.pointerId);
    setDragging(true);
  }

  function onPointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const current = drag.current;
    const point = current && pointFrom(event);
    if (!current || !point) return;
    if (current.kind === 'draw') setBox(boxFromPoints(current.anchor, point));
    else if (current.kind === 'move') {
      setBox(moveBox(current.origin, point.x - current.start.x, point.y - current.start.y));
    } else {
      setBox(
        resizeBox(
          current.origin,
          current.handle,
          point.x - current.start.x,
          point.y - current.start.y,
        ),
      );
    }
  }

  function onPointerEnd(event: ReactPointerEvent<HTMLDivElement>) {
    const current = drag.current;
    if (!current) return;
    drag.current = null;
    setDragging(false);
    // 只点了一下、没拖出像样的框：留着原来的
    if (current.kind === 'draw') {
      setBox((now) => (now && isUsableBox(now) ? now : current.previous));
    }
    event.currentTarget.releasePointerCapture?.(event.pointerId);
  }

  function onBoxKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (!box || busy) return;
    const step = event.shiftKey ? NUDGE_BIG : NUDGE;
    const dx = event.key === 'ArrowRight' ? step : event.key === 'ArrowLeft' ? -step : 0;
    const dy = event.key === 'ArrowDown' ? step : event.key === 'ArrowUp' ? -step : 0;
    if (dx === 0 && dy === 0) return;
    event.preventDefault();
    // Alt + 方向键：右下角跟着动（调整大小）；只按方向键：整个框挪
    setBox(event.altKey ? resizeBox(box, 'se', dx, dy) : moveBox(box, dx, dy));
  }

  function onStageKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.target !== event.currentTarget || !source || busy) return;
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    focusBox.current = true;
    setBox(box ?? centeredBox(FIRST_BOX_SHARE, source.image.width / source.image.height));
  }

  // 文件拖到对话框里的任何地方都算选了它。拖文件的事件一律拦下：不拦的话浏览器会把文件当网页打开，
  // 把整个界面换掉（存的时候不收，只是不让它打开）
  function onDragOver(event: ReactDragEvent<HTMLElement>) {
    if (!event.dataTransfer.types.includes('Files')) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = busy ? 'none' : 'copy';
  }

  function onDrop(event: ReactDragEvent<HTMLElement>) {
    if (!event.dataTransfer.types.includes('Files')) return;
    event.preventDefault();
    const dropped = event.dataTransfer.files[0];
    if (dropped) void loadFile(dropped);
  }

  async function save() {
    if (!result || busy) return;
    setBusy(true);
    setProblem(null);
    try {
      const data = await encodePng(result);
      const entry = await library.import(kind, `${name.trim() || defaultName}.png`, data);
      onSaved(entry);
      onClose();
    } catch (error) {
      setProblem(format(t.stampExtract.saveFailed, { reason: describeError(error) }));
      setBusy(false);
    }
  }

  const sourceProblem = sourceKind === 'file' ? fileProblem : pageProblem;
  const noInk = region !== null && result === null;
  const inkLabel = ink === 'auto' ? null : inkName(ink);
  const noInkText =
    inkLabel === null ? t.stampExtract.noInkAuto : format(t.stampExtract.noInk, { ink: inkLabel });
  /** “存入印章库”为什么点不了，鼠标停在上面时说 */
  const notReady =
    result !== null
      ? undefined
      : regionProblem !== null
        ? regionProblem
        : noInk
          ? noInkText
          : regionBusy
            ? t.stampExtract.loading
            : t.stampExtract.needBox;

  return (
    <dialog
      ref={dialog}
      className="mg-dialog mg-extract-dialog"
      aria-label={title}
      onKeyDown={(event) => event.stopPropagation()}
      onDragOver={onDragOver}
      onDrop={onDrop}
      onCancel={(event) => {
        event.preventDefault();
        // 这个对话框开在印章库对话框里面（组件树上是它的子孙）：不拦的话 React 会把 cancel
        // 也递给印章库的 onCancel，一个 Esc 两层都关了
        event.stopPropagation();
        if (!busy) onClose();
      }}
    >
      <header className="mg-dialog-title">{title}</header>
      {/* 不用浏览器自带的校验气泡 */}
      <form
        className="mg-extract-form"
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <div className="mg-extract-body">
          <section className="mg-extract-source">
            <div className="mg-extract-row" role="radiogroup" aria-label={t.stampExtract.source}>
              <label className="mg-extract-option">
                <input
                  type="radio"
                  name={`${ids}-source`}
                  checked={sourceKind === 'file'}
                  disabled={busy}
                  onChange={() => setSourceKind('file')}
                />
                <span>{t.stampExtract.sourceFile}</span>
              </label>
              {pageAvailable ? (
                <label className="mg-extract-option">
                  <input
                    type="radio"
                    name={`${ids}-source`}
                    checked={sourceKind === 'page'}
                    disabled={busy}
                    onChange={() => {
                      // 从页面上提取要复制权限：没有的先要权限密码，输对了接着换过去
                      const pick = () => setSourceKind('page');
                      if (documentId === null || permitted(editorStore, documentId, 'copy', pick)) {
                        pick();
                      }
                    }}
                  />
                  <span>{t.stampExtract.sourcePage}</span>
                </label>
              ) : null}
            </div>

            {sourceKind === 'file' ? (
              <div className="mg-extract-row">
                <button
                  type="button"
                  className="mg-extract-choose"
                  disabled={busy}
                  onClick={() => fileInput.current?.click()}
                >
                  {t.stampExtract.chooseFile}
                </button>
                {file ? (
                  <span className="mg-extract-file-name" title={file.name}>
                    {file.name}
                  </span>
                ) : null}
              </div>
            ) : (
              <PagePager
                page={pageIndex}
                count={pageCount}
                disabled={busy}
                onChange={setPageIndex}
                prefix="mg-extract"
                labels={{
                  previous: t.stampExtract.previousPage,
                  next: t.stampExtract.nextPage,
                  page: t.stampExtract.page,
                  total: t.stampExtract.pageCount,
                }}
              />
            )}

            <div className="mg-extract-stage-area" aria-busy={pageLoading}>
              {sourceProblem ? (
                <p className="mg-extract-error" role="alert">
                  {sourceProblem}
                </p>
              ) : null}
              {source ? (
                <div
                  ref={stage}
                  className="mg-extract-stage"
                  role="group"
                  tabIndex={0}
                  aria-label={t.stampExtract.stage}
                  aria-describedby={`${ids}-stage-help`}
                  onKeyDown={onStageKeyDown}
                  onPointerDown={onPointerDown}
                  onPointerMove={onPointerMove}
                  onPointerUp={onPointerEnd}
                  onPointerCancel={onPointerEnd}
                >
                  <canvas ref={sourceCanvas} className="mg-extract-source-canvas" />
                  {box ? (
                    <div
                      ref={boxNode}
                      className="mg-extract-box"
                      role="group"
                      tabIndex={0}
                      aria-label={t.stampExtract.box}
                      aria-describedby={`${ids}-box-help`}
                      style={{
                        left: `${box.x * 100}%`,
                        top: `${box.y * 100}%`,
                        width: `${box.width * 100}%`,
                        height: `${box.height * 100}%`,
                      }}
                      onKeyDown={onBoxKeyDown}
                    >
                      {HANDLES.map((handle) => (
                        <span
                          key={handle}
                          className="mg-box-handle mg-extract-handle"
                          data-handle={handle}
                          aria-hidden="true"
                        />
                      ))}
                    </div>
                  ) : null}
                </div>
              ) : sourceKind === 'file' ? (
                <p className="mg-extract-placeholder">{t.stampExtract.noFile}</p>
              ) : pageLoading ? (
                <p className="mg-extract-placeholder">{t.stampExtract.loadingPage}</p>
              ) : null}
              {/* 画了框之后提示的位置还留着：整行拿掉的话对话框变矮、重新居中，正在拖的框就跟指针错开了 */}
              {source ? <p className="mg-extract-hint">{box ? '' : t.stampExtract.hint}</p> : null}
              <p id={`${ids}-stage-help`} hidden>
                {t.stampExtract.stageHelp}
              </p>
              <p id={`${ids}-box-help`} hidden>
                {t.stampExtract.boxHelp}
              </p>
            </div>
          </section>

          <section className="mg-extract-controls">
            <figure className="mg-extract-preview" aria-label={t.stampExtract.preview}>
              <div
                className="mg-extract-preview-area"
                data-background={background}
                aria-busy={regionBusy}
              >
                {result ? (
                  <canvas
                    ref={previewCanvas}
                    className="mg-extract-result"
                    role="img"
                    aria-label={t.stampExtract.preview}
                  />
                ) : null}
                {regionProblem ? (
                  <p className="mg-extract-error" role="alert">
                    {regionProblem}
                  </p>
                ) : noInk ? (
                  <p className="mg-extract-placeholder" role="status">
                    {noInkText}
                  </p>
                ) : !result ? (
                  <p className="mg-extract-placeholder" role="status">
                    {regionBusy ? t.stampExtract.loading : t.stampExtract.previewEmpty}
                  </p>
                ) : null}
              </div>
              <figcaption className="mg-extract-caption" aria-live="polite">
                {result ? format(t.stampExtract.size, { w: result.width, h: result.height }) : ''}
              </figcaption>
            </figure>

            <div
              className="mg-extract-row"
              role="radiogroup"
              aria-label={t.stampExtract.background}
            >
              {(['checker', 'white'] as const).map((value) => (
                <label key={value} className="mg-extract-option">
                  <input
                    type="radio"
                    name={`${ids}-background`}
                    checked={background === value}
                    onChange={() => setBackground(value)}
                  />
                  <span>
                    {value === 'checker'
                      ? t.stampExtract.backgroundChecker
                      : t.stampExtract.backgroundWhite}
                  </span>
                </label>
              ))}
            </div>

            <div className="mg-extract-field" role="radiogroup" aria-label={t.stampExtract.color}>
              <span className="mg-extract-caption">{t.stampExtract.color}</span>
              <div className="mg-extract-row">
                {INK_CHOICES.map((choice) => (
                  <label key={choice} className="mg-extract-option">
                    <input
                      type="radio"
                      name={`${ids}-ink`}
                      checked={ink === choice}
                      disabled={busy}
                      onChange={() => setInk(choice)}
                    />
                    <span>{inkChoiceLabel(choice)}</span>
                  </label>
                ))}
                {ink === 'auto' && result ? (
                  <span className="mg-extract-note" aria-live="polite">
                    {format(t.stampExtract.recognized, { ink: inkName(result.ink) })}
                  </span>
                ) : null}
              </div>
            </div>

            <div className="mg-extract-field">
              <label htmlFor={`${ids}-strength`} className="mg-extract-caption">
                {t.stampExtract.strength}
              </label>
              <div className="mg-extract-row">
                <input
                  id={`${ids}-strength`}
                  type="range"
                  className="mg-extract-strength"
                  min={0}
                  max={100}
                  step={1}
                  value={strength}
                  disabled={busy}
                  aria-valuetext={String(strength)}
                  onChange={(event) => setStrength(Number(event.currentTarget.value))}
                />
                <output className="mg-extract-note" htmlFor={`${ids}-strength`}>
                  {strength}
                </output>
              </div>
            </div>

            <div className="mg-extract-row">
              <label className="mg-extract-option">
                <input
                  type="checkbox"
                  checked={despeckle}
                  disabled={busy}
                  onChange={(event) => setDespeckle(event.currentTarget.checked)}
                />
                <span>{t.stampExtract.despeckle}</span>
              </label>
            </div>

            <div
              className="mg-extract-field"
              role="radiogroup"
              aria-label={t.stampExtract.colorMode}
            >
              <span className="mg-extract-caption">{t.stampExtract.colorMode}</span>
              <div className="mg-extract-row">
                {(['solid', 'original'] as const).map((value) => (
                  <label key={value} className="mg-extract-option">
                    <input
                      type="radio"
                      name={`${ids}-color-mode`}
                      checked={colorMode === value}
                      disabled={busy}
                      onChange={() => setColorMode(value)}
                    />
                    <span>
                      {value === 'solid' ? t.stampExtract.colorSolid : t.stampExtract.colorOriginal}
                    </span>
                  </label>
                ))}
              </div>
            </div>

            <div className="mg-extract-field">
              <label htmlFor={`${ids}-name`} className="mg-extract-caption">
                {t.stampExtract.name}
              </label>
              <input
                id={`${ids}-name`}
                type="text"
                className="mg-extract-name"
                value={name}
                disabled={busy}
                onChange={(event) => setTypedName(event.currentTarget.value)}
              />
            </div>
          </section>
        </div>
        {problem ? (
          <p className="mg-extract-error mg-extract-save-error" role="alert">
            {problem}
          </p>
        ) : null}
        <p className="mg-extract-notice">{t.stampExtract.notice}</p>
        <footer className="mg-dialog-actions mg-extract-actions">
          <button type="button" disabled={busy} onClick={onClose}>
            {t.stampExtract.cancel}
          </button>
          <button type="submit" disabled={!ready} title={notReady}>
            {busy ? t.stampExtract.saving : t.stampExtract.save}
          </button>
        </footer>
      </form>
      <input
        ref={fileInput}
        hidden
        type="file"
        accept={IMAGE_FILE_ACCEPT}
        aria-label={t.stampExtract.chooseFile}
        onChange={(event) => {
          const chosen = event.currentTarget.files?.[0];
          event.currentTarget.value = '';
          if (chosen) void loadFile(chosen);
        }}
      />
    </dialog>
  );
}
