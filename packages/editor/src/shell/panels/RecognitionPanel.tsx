import { memo, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Icon, IconButton } from '@magpdf/ui';
import { canvasRegistry } from '../../canvas/canvasController';
import {
  autoOcrDone,
  findOcrMatches,
  matchPosition,
  ocrPageText,
  ocrSections,
  ocrTableText,
  ocrText,
  pageHighlight,
  quadBounds,
} from '../../document/ocr';
import type {
  OcrAutoState,
  OcrFocus,
  OcrLanguage,
  OcrLine,
  OcrMatch,
  OcrPageState,
  OcrSection,
  OcrStamp,
} from '../../document/ocr';
import { boxAround } from '../../document/stampSource';
import { describeError } from '../../engine/transport';
import { format, t } from '../../i18n';
import { activeDocument, editorStore, useEditorStore } from '../../store/editorStore';
import type { DocumentState } from '../../store/editorStore';
import {
  addBlockedReason,
  documentRestriction,
  guardNativeCopy,
  permitted,
} from '../../store/pageAccess';
import { deskewBlocked, pageTilt } from '../../store/tilt';
import { useEditorHost } from '../editorHost';
import { deskewPages, pageAbilities, turnPages } from '../pageActions';
import type { PageTarget } from '../pageActions';
import { PanelFrame, PanelSearch } from './PanelFrame';
import type { StampExtractPreset } from './StampExtractDialog';
import { StampLibraryDialog } from './StampLibraryDialog';

const LANGUAGES: readonly OcrLanguage[] = ['mixed', 'english'];

/** 已经处理过的 Ctrl+F：面板重新挂载（切换工作区）时不再抢焦点 */
let handledFindRequest = 0;

/** 行上的几个动作：身份一直不变（行才能不跟着整个面板重画），干活时用最新的那一份 */
interface LineActions {
  readonly select: (line: number) => void;
  readonly copyLine: (line: number) => void;
  readonly copyParagraph: (block: number) => void;
}

const NO_ACTIONS: LineActions = {
  select: () => undefined,
  copyLine: () => undefined,
  copyParagraph: () => undefined,
};

/**
 * 识别面板（方案 6.2、8.5）：识别当前页的文字，在识别出的文字里查找，复制。
 * 识别出的行按版面的先后列在下面（段落、表格，最后印章），点一行、一张表、一个印章在画布上标出它；查找命中的字在
 * 画布上高亮，Enter、Shift+Enter 换一处。文档里有扫描页时显示后台自动识别的进度，可以暂停、继续。
 */
export function RecognitionPanel() {
  const host = useEditorHost();
  const doc = useEditorStore(activeDocument);
  const language = useEditorStore((s) => s.ocrLanguage);
  const findRequest = useEditorStore((s) => s.ocrFindRequest);
  const findInput = useRef<HTMLSpanElement>(null);
  const [query, setQuery] = useState(doc?.ocrHighlight?.query ?? '');
  // 正在写文字层的页（`文档 id:页序号`），写完之前按钮不让再点
  const [writing, setWriting] = useState<string | null>(null);
  // 点了印章的「提取…」：开着印章库和提取印章对话框
  const [extract, setExtract] = useState<
    (StampExtractPreset & { readonly documentId: string }) | null
  >(null);
  const extractOpener = useRef<HTMLElement | null>(null);
  const latest = useRef<LineActions>(NO_ACTIONS);
  const [actions] = useState<LineActions>(() => ({
    select: (line) => latest.current.select(line),
    copyLine: (line) => latest.current.copyLine(line),
    copyParagraph: (block) => latest.current.copyParagraph(block),
  }));

  // 换了文档：查找框换成那份文档的查找词
  const documentId = doc?.snapshot.id ?? null;
  useEffect(() => {
    setQuery(
      documentId ? (editorStore.getState().documents[documentId]?.ocrHighlight?.query ?? '') : '',
    );
  }, [documentId]);

  // Ctrl+F：光标放进查找框
  useEffect(() => {
    if (findRequest <= handledFindRequest) return;
    const input = findInput.current?.querySelector('input');
    if (!input) return;
    handledFindRequest = findRequest;
    input.focus();
    input.select();
  }, [findRequest, documentId]);

  // 印章库关了：焦点回到打开它的「提取…」
  useEffect(() => {
    if (extract) return;
    extractOpener.current?.focus();
    extractOpener.current = null;
  }, [extract]);

  const matches = useMemo(() => findOcrMatches(doc?.ocr, query), [doc?.ocr, query]);

  if (!doc) {
    return (
      <PanelFrame>
        <p className="mg-empty">{t.ocr.noDocument}</p>
      </PanelFrame>
    );
  }
  const id = doc.snapshot.id;
  const canRecognize = Boolean(host?.recognizePage && host.documentEditor(id));
  const canWriteLayer = Boolean(host?.applyOcrLayer && host.documentEditor(id));
  const page = doc.currentPage;
  const state = doc.ocr?.[page];
  const result = state?.status === 'done' ? state : null;
  const sections = result ? ocrSections(result) : [];
  const hasLayer = doc.snapshot.pages[page]?.objects.some((object) => object.ocrText) ?? false;
  // 这一页连添加都不行时文字写不进文件：按钮灰着，下面说原因
  const layerBlocked = addBlockedReason(doc, page);
  const writingKey = `${id}:${page}`;
  const focus = doc.ocrHighlight?.focus ?? null;
  const focusAt = matchPosition(matches, focus);
  // 列表里标成选中的行：点过的那一行，或者查找当前那一处占的几行
  const onLines = new Set(
    focus?.page !== page
      ? []
      : focus.kind === 'line'
        ? [focus.line]
        : focus.kind === 'match'
          ? (matches[focusAt]?.parts.map((part) => part.line) ?? [])
          : [],
  );
  const hitLines = new Set(
    matches.filter((match) => match.page === page).flatMap((m) => m.parts.map((p) => p.line)),
  );
  // 提取印章要取页面的图，和「提取印章…」里「当前文档的页面」要的一样
  const library = host?.stampLibrary;
  const extractBlocked = !library
    ? t.ocr.extractNoLibrary
    : host.renderRegion && host.pageThumbnail && host.documentEditor(id)
      ? null
      : t.stampExtract.pageFailed;

  const reveal = (next: OcrFocus | null, nextQuery: string) => {
    const store = editorStore.getState();
    if (!next && nextQuery.length === 0) {
      store.setOcrHighlight(id, null);
      return;
    }
    store.setOcrHighlight(id, { query: nextQuery, focus: next });
    if (!next) return;
    // 露出当前指着的那几个字（或那一行、那张表、那个印章）
    const highlight = { query: nextQuery, focus: next };
    const { outline } = pageHighlight(next.page, store.documents[id]?.ocr?.[next.page], highlight);
    if (outline.length > 0) {
      canvasRegistry.get(id)?.revealPageRect(next.page, quadBounds(outline.flat()));
    }
  };

  const goTo = (match: OcrMatch | undefined, nextQuery: string) =>
    reveal(match ? { kind: 'match', page: match.page, nth: match.nth } : null, nextQuery);

  const search = (value: string) => {
    setQuery(value);
    const found = findOcrMatches(doc.ocr, value);
    // 从当前页起找第一处
    goTo(found.find((match) => match.page >= page) ?? found[0], value);
  };

  const step = (direction: 1 | -1) => {
    if (matches.length === 0) return;
    const from = focusAt < 0 ? (direction === 1 ? -1 : 0) : focusAt;
    goTo(matches[(from + direction + matches.length) % matches.length], query);
  };

  const recognize = () => {
    if (!host?.recognizePage) return;
    void host.recognizePage(id, page, language);
  };

  const writeLayer = () => {
    if (!host?.applyOcrLayer) return;
    setWriting(writingKey);
    void host.applyOcrLayer(id, page).finally(() => setWriting(null));
  };

  const copy = (text: string, done: string, from = page) => {
    // 识别出来的文字也是这份文档的内容：不许复制的先要权限密码，输对了接着复制
    if (!permitted(editorStore, id, 'copy', () => copy(text, done, from), { pages: [from] }))
      return;
    const store = editorStore.getState();
    const clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard;
    if (!clipboard) {
      store.setStatusMessage(format(t.ocr.copyFailed, { reason: t.ocr.noClipboard }));
      return;
    }
    clipboard
      .writeText(text)
      .then(() => store.setStatusMessage(done))
      .catch((error: unknown) =>
        store.setStatusMessage(format(t.ocr.copyFailed, { reason: describeError(error) })),
      );
  };

  const copyTable = (block: number) => {
    const table = result?.blocks[block];
    if (table?.kind !== 'table') return;
    const done = format(t.ocr.copiedTable, { rows: table.rows, columns: table.columns });
    copy(ocrTableText(table), done);
  };

  const openExtract = (stamp: OcrStamp, opener: HTMLElement) => {
    const open = () => {
      const size = editorStore.getState().documents[id]?.snapshot.pages[page];
      if (!size) return;
      canvasRegistry.get(id)?.commitTextEdit();
      extractOpener.current = opener;
      const box = boxAround(stamp.quad, size.width, size.height);
      setExtract({ documentId: id, page, box, ink: stamp.ink });
    };
    // 从页面上取图要复制权限：和提取印章对话框里选「当前文档的页面」一样
    if (permitted(editorStore, id, 'copy', open, { pages: [page] })) open();
  };

  latest.current = {
    select: (line) => reveal({ kind: 'line', page, line }, query),
    copyLine: (line) => {
      const found = result?.lines[line];
      if (found) copy(found.text, format(t.ocr.copied, { count: 1 }));
    },
    copyParagraph: (block) => {
      const paragraph = result?.blocks[block];
      if (paragraph?.kind === 'paragraph') copy(paragraph.text, t.ocr.copiedParagraph);
    },
  };

  const onListKey = (event: ReactKeyboardEvent<HTMLOListElement>) => {
    if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== 'c' || !focus) return;
    const selected = selectedText(doc.ocr, focus, matches[focusAt]);
    if (selected) {
      event.preventDefault();
      copy(selected.text, selected.done, focus.page);
    }
  };

  const rows = (section: OcrSection) =>
    section.lines.map((index, i) => (
      <LineRow
        key={index}
        index={index}
        line={result!.lines[index]!}
        on={onLines.has(index)}
        hit={hitLines.has(index)}
        // 多于一行的段：第一行多一个「复制整段」
        paragraph={
          i === 0 && section.kind === 'paragraph' && section.lines.length > 1
            ? section.index
            : undefined
        }
        actions={actions}
      />
    ));

  const renderSection = (section: OcrSection): ReactNode => {
    if (section.kind === 'paragraph') {
      if (section.lines.length === 1) return rows(section)[0];
      return (
        <li key={`b${section.index}`} className="mg-ocr-group mg-ocr-paragraph">
          <ol className="mg-ocr-group-lines">{rows(section)}</ol>
        </li>
      );
    }
    if (section.kind === 'table') {
      const table = result?.blocks[section.index];
      if (table?.kind !== 'table') return null;
      const size = { rows: table.rows, columns: table.columns };
      return (
        <li key={`b${section.index}`} className="mg-ocr-group mg-ocr-table">
          <GroupHeading
            title={format(t.ocr.table, size)}
            selected={
              focus?.kind === 'table' && focus.page === page && focus.block === section.index
            }
            onSelect={() => reveal({ kind: 'table', page, block: section.index }, query)}
          >
            <button
              type="button"
              className="mg-ocr-heading-action"
              title={t.ocr.copyTableTitle}
              onClick={() => copyTable(section.index)}
            >
              {t.ocr.copyTable}
            </button>
          </GroupHeading>
          {section.lines.length > 0 ? (
            <ol className="mg-ocr-group-lines">{rows(section)}</ol>
          ) : null}
        </li>
      );
    }
    const stamp = result?.stamps[section.index];
    if (!stamp) return null;
    return (
      <li key={`s${section.index}`} className="mg-ocr-group mg-ocr-stamp">
        <GroupHeading
          title={format(t.ocr.stamp, {
            shape: t.ocr.stampShapes[stamp.shape],
            ink: t.ocr.stampInks[stamp.ink],
          })}
          selected={focus?.kind === 'stamp' && focus.page === page && focus.stamp === section.index}
          onSelect={() => reveal({ kind: 'stamp', page, stamp: section.index }, query)}
        >
          <button
            type="button"
            className="mg-ocr-heading-action mg-ocr-extract"
            disabled={extractBlocked !== null}
            title={extractBlocked ?? t.ocr.extractTitle}
            onClick={(event) => openExtract(stamp, event.currentTarget)}
          >
            {t.ocr.extract}
          </button>
        </GroupHeading>
        {section.lines.length > 0 ? <ol className="mg-ocr-group-lines">{rows(section)}</ol> : null}
      </li>
    );
  };

  return (
    <PanelFrame
      className="mg-ocr-panel"
      // 焦点在面板里时 Tab、空格是控件自己的（不往外传，外壳就不会拿去切换面板、临时抓手），键盘才走得到行和按钮
      onKeyDown={(event) => {
        const plain = !event.ctrlKey && !event.metaKey;
        if (plain && (event.key === 'Tab' || event.key === ' ')) event.stopPropagation();
      }}
    >
      <div className="mg-ocr-controls">
        <label className="mg-ocr-language">
          <span>{t.ocr.language}</span>
          <select
            className="mg-input"
            value={language}
            onChange={(event) =>
              editorStore.getState().setOcrLanguage(event.target.value as OcrLanguage)
            }
          >
            {LANGUAGES.map((value) => (
              <option key={value} value={value}>
                {t.ocr.languages[value]}
              </option>
            ))}
          </select>
        </label>
        <button
          type="button"
          className="mg-ocr-button mg-ocr-primary"
          disabled={!canRecognize || state?.status === 'running'}
          onClick={recognize}
        >
          <Icon name="scan" size={14} />
          {state?.status === 'running' ? t.ocr.recognizing : t.ocr.recognize}
        </button>
      </div>
      {canRecognize ? (
        <p
          className={`mg-ocr-status${state?.status === 'failed' ? ' mg-ocr-error' : ''}`}
          role="status"
        >
          {statusText(page, state)}
        </p>
      ) : (
        <p className="mg-empty">{t.ocr.unavailable}</p>
      )}
      {result?.stale ? <p className="mg-ocr-stale">{t.ocr.stale}</p> : null}
      <TiltBar doc={doc} page={page} />
      {canRecognize && doc.ocrAuto && doc.ocrAuto.scanPages.length > 0 ? (
        <AutoProgress id={id} auto={doc.ocrAuto} pages={doc.ocr} />
      ) : null}
      <div
        className="mg-ocr-find"
        onKeyDown={(event) => {
          // 查找框里 Enter 换下一处，Shift+Enter 换上一处
          if (event.key === 'Enter' && event.target instanceof HTMLInputElement) {
            event.preventDefault();
            step(event.shiftKey ? -1 : 1);
          }
        }}
      >
        <span ref={findInput} className="mg-ocr-find-input">
          <PanelSearch placeholder={t.ocr.find} value={query} onChange={search} />
        </span>
        <span className="mg-ocr-find-count" aria-live="polite">
          {query
            ? matches.length > 0
              ? format(t.ocr.findCount, {
                  at: focusAt < 0 ? 0 : focusAt + 1,
                  total: matches.length,
                })
              : t.ocr.noMatches
            : null}
        </span>
        <IconButton
          icon="caretRight"
          small
          className="mg-ocr-previous"
          label={t.ocr.previous}
          disabled={matches.length === 0}
          onClick={() => step(-1)}
        />
        <IconButton
          icon="caretRight"
          small
          className="mg-ocr-next"
          label={t.ocr.next}
          disabled={matches.length === 0}
          onClick={() => step(1)}
        />
      </div>
      {result && sections.length > 0 ? (
        <>
          <ol
            className="mg-ocr-lines"
            onKeyDown={onListKey}
            onCopy={(event) => guardNativeCopy(editorStore, id, event)}
          >
            {sections.map(renderSection)}
          </ol>
          {result.lines.length > 0 ? (
            <button
              type="button"
              className="mg-ocr-button"
              onClick={() => copy(ocrPageText(result), t.ocr.copiedPage)}
            >
              {t.ocr.copyPage}
            </button>
          ) : null}
          {canWriteLayer && result.lines.length > 0 ? (
            <div className="mg-ocr-layer">
              <button
                type="button"
                className="mg-ocr-button"
                disabled={writing !== null || layerBlocked !== null}
                title={layerBlocked ?? undefined}
                onClick={writeLayer}
              >
                {writing === writingKey
                  ? t.ocr.writingLayer
                  : hasLayer
                    ? t.ocr.updateLayer
                    : t.ocr.writeLayer}
              </button>
              <p className="mg-ocr-hint">
                {layerBlocked ?? (hasLayer ? t.ocr.layerPresent : t.ocr.layerHint)}
              </p>
            </div>
          ) : null}
        </>
      ) : null}
      <p className="mg-ocr-hint">{t.ocr.hint}</p>
      {host?.clearOcrCache ? (
        <button type="button" className="mg-ocr-button" onClick={() => void host.clearOcrCache?.()}>
          {t.ocr.clearCache}
        </button>
      ) : null}
      {extract && library
        ? createPortal(
            <StampLibraryDialog
              library={library}
              extract={extract}
              onClose={() => setExtract(null)}
            />,
            document.body,
          )
        : null}
    </PanelFrame>
  );
}

/** 识别出的一行。把握不大的字下面加点线，读屏读一句说明。 */
const LineRow = memo(function LineRow({
  index,
  line,
  on,
  hit,
  paragraph,
  actions,
}: {
  readonly index: number;
  readonly line: OcrLine;
  readonly on: boolean;
  readonly hit: boolean;
  /** 这一行是多行段落的第一行时，那一段在 `blocks` 里的下标 */
  readonly paragraph: number | undefined;
  readonly actions: LineActions;
}) {
  const description = useId();
  const low = useMemo(() => lowCharMarks(line), [line]);
  return (
    <li className={`mg-ocr-line${on ? ' mg-on' : ''}${hit ? ' mg-hit' : ''}`}>
      <button
        type="button"
        className="mg-ocr-line-text"
        aria-current={on}
        aria-describedby={low ? description : undefined}
        title={line.lowConfidence ? t.ocr.lowConfidence : low ? t.ocr.lowCharsTitle : undefined}
        onClick={() => actions.select(index)}
      >
        {line.lowConfidence ? (
          <span className="mg-ocr-low" role="img" aria-label={t.ocr.lowConfidence} />
        ) : null}
        <span className="mg-ocr-line-label">{low ? low.label : line.text}</span>
      </button>
      {paragraph === undefined ? null : (
        <button
          type="button"
          className="mg-ocr-paragraph-copy"
          onClick={() => actions.copyParagraph(paragraph)}
        >
          {t.ocr.copyParagraph}
        </button>
      )}
      <button
        type="button"
        className="mg-ocr-line-copy"
        title={t.ocr.copyLineTitle}
        onClick={() => actions.copyLine(index)}
      >
        {t.ocr.copyLine}
      </button>
      {low ? (
        <span id={description} hidden>
          {low.spoken}
        </span>
      ) : null}
    </li>
  );
});

/** 表格、印章的标题行：点标题在页面上标出它，右边是它的按钮。 */
function GroupHeading({
  title,
  selected,
  onSelect,
  children,
}: {
  readonly title: string;
  readonly selected: boolean;
  readonly onSelect: () => void;
  readonly children: ReactNode;
}) {
  return (
    <div className={`mg-ocr-heading${selected ? ' mg-on' : ''}`}>
      <button
        type="button"
        className="mg-ocr-heading-title"
        aria-current={selected}
        onClick={onSelect}
      >
        {title}
      </button>
      {children}
    </div>
  );
}

/** 把握不大的字：连着的合成一段加点线；读屏说一句（字少时念出是哪几个，多了只说几个），不逐字念。 */
function lowCharMarks(line: OcrLine): { label: ReactNode[]; spoken: string } | null {
  if (line.lowChars.length === 0) return null;
  const points = Array.from(line.text);
  const low = new Set(line.lowChars);
  const label: ReactNode[] = [];
  const runs: string[] = [];
  let count = 0;
  for (let start = 0; start < points.length;) {
    const marked = low.has(start);
    let end = start + 1;
    while (end < points.length && low.has(end) === marked) end++;
    const text = points.slice(start, end).join('');
    // 只有空格的不标：看不见，也没有可核对的字
    if (marked && text.trim()) {
      label.push(
        <span key={start} className="mg-ocr-low-char">
          {text}
        </span>,
      );
      runs.push(text.trim());
      count += Array.from(text.replace(/\s/g, '')).length;
    } else {
      label.push(text);
    }
    start = end;
  }
  if (count === 0) return null;
  const spoken =
    runs.length <= 3 && count <= 8
      ? format(t.ocr.lowChars, { chars: runs.join('、') })
      : format(t.ocr.lowCharsCount, { n: count });
  return { label, spoken };
}

/** Ctrl + C 复制的是选中的那一行（查找当前那一处算它开头那一行），选中的是表格、印章时复制它的字。 */
function selectedText(
  pages: DocumentState['ocr'],
  focus: OcrFocus,
  match: OcrMatch | undefined,
): { readonly text: string; readonly done: string } | null {
  const result = pages?.[focus.page];
  if (result?.status !== 'done') return null;
  if (focus.kind === 'table') {
    const table = result.blocks[focus.block];
    if (table?.kind !== 'table') return null;
    const size = { rows: table.rows, columns: table.columns };
    return { text: ocrTableText(table), done: format(t.ocr.copiedTable, size) };
  }
  const indices =
    focus.kind === 'stamp'
      ? (result.stamps[focus.stamp]?.lines ?? [])
      : [focus.kind === 'line' ? focus.line : match?.parts[0]?.line];
  const lines = indices.flatMap((index) =>
    index === undefined ? [] : (result.lines[index] ?? []),
  );
  if (lines.length === 0) return null;
  return { text: ocrText(lines), done: format(t.ocr.copied, { count: lines.length }) };
}

/** 当前页认出放倒了、放歪了：说一句，给「转正」或「纠偏」（《交互设计》5.6）。放倒了只说放倒 */
function TiltBar({ doc, page }: { doc: DocumentState; page: number }) {
  const host = useEditorHost();
  const id = doc.snapshot.id;
  const tilt = pageTilt(doc.ocr?.[page]);
  if (!tilt) return null;
  const can = pageAbilities(host, id);
  const target: PageTarget = {
    host,
    documentId: id,
    scrollToPage: (index) => canvasRegistry.get(id)?.scrollToPage(index),
  };
  const turned = 'turn' in tilt;
  if (!(turned ? can.turn : can.deskew)) return null;
  const blocked = turned ? documentRestriction(doc, 'assemble') : deskewBlocked(doc, [page]);
  return (
    <div className="mg-ocr-tilt">
      <span>
        {turned
          ? tilt.turn === 180
            ? t.tilt.upsideDown
            : t.tilt.sideways
          : format(t.tilt.skewed, { angle: Math.abs(tilt.skew).toFixed(1) })}
      </span>
      <button
        type="button"
        className="mg-option-button"
        disabled={blocked !== null}
        title={blocked ?? undefined}
        onClick={() => (turned ? turnPages(target, [page]) : deskewPages(target, [page]))}
      >
        {turned ? t.tilt.turn : t.tilt.deskew}
      </button>
    </div>
  );
}

/** 后台自动识别的进度；还有页没识别时可以暂停、继续。 */
function AutoProgress({
  id,
  auto,
  pages,
}: {
  id: string;
  auto: OcrAutoState;
  pages: Readonly<Record<number, OcrPageState>> | undefined;
}) {
  const total = auto.scanPages.length;
  const done = autoOcrDone(auto, pages);
  const finished = auto.checked && done >= total;
  return (
    <div className="mg-ocr-auto">
      <span className="mg-ocr-auto-text" aria-live="polite">
        {finished
          ? format(t.ocr.autoDone, { total })
          : format(auto.paused ? t.ocr.autoPaused : t.ocr.autoRunning, { done, total })}
      </span>
      {finished ? null : (
        <button
          type="button"
          className="mg-ocr-button"
          onClick={() => editorStore.getState().setOcrAutoPaused(id, !auto.paused)}
        >
          {auto.paused ? t.ocr.resumeAuto : t.ocr.pauseAuto}
        </button>
      )}
    </div>
  );
}

function statusText(page: number, state: OcrPageState | undefined): string {
  const n = page + 1;
  switch (state?.status) {
    case 'running':
      return format(t.ocr.running, { n });
    case 'done':
      return state.lines.length === 0
        ? format(t.ocr.doneEmpty, { n })
        : state.cached
          ? format(t.ocr.doneCached, { n, count: state.lines.length })
          : format(t.ocr.done, {
              n,
              count: state.lines.length,
              seconds: (state.elapsedMs / 1000).toFixed(1),
            });
    case 'failed':
      return format(t.ocr.failed, { n, reason: state.message });
    default:
      return format(t.ocr.notRecognized, { n });
  }
}
