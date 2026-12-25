import type { OcrLayerLine, OcrPageResult, OcrStampInk, OcrStampShape } from '@magpdf/protocol';
import type { Point, Rect } from '../geometry';

/**
 * 识别文字（OCR，方案 6.1、6.2）在界面这边的记录。识别结果只在本次会话里有效，关掉文档就没了；
 * 用户写入文字层并保存之后才进文件（缓存在后续里程碑）。
 */

/** 识别语言：中英文混排用多语言模型，纯英文单证用英文专用模型（方案 6.5、V09 的建议）。 */
export type OcrLanguage = 'mixed' | 'english';

/**
 * 页面坐标（pt，左上角为原点，y 向下）的四点框，按文字的读法排：第一个点是这一行字的左上角，然后顺着字的右上、
 * 右下、左下。字是倒的、竖着的，第一个点就不在图像的左上。
 */
export type OcrQuad = readonly [Point, Point, Point, Point];

/** 识别出的一行。 */
export interface OcrLine {
  readonly text: string;
  readonly quad: OcrQuad;
  readonly confidence: number;
  /** 置信度低，界面提示用户核对 */
  readonly lowConfidence: boolean;
  /**
   * 每个字沿着这一行从哪到哪：0 是行首那条边（第一点到第四点），1 是行尾那条边。和 `text` 的字（Unicode 码位，
   * 空格也算）一一对应，从小到大、不重叠。定不出位置时是空的，按整行处理。
   */
  readonly chars: readonly (readonly [number, number])[];
  /** 把握不大的字在 `text` 里是第几个（码位，从 0 起），从小到大 */
  readonly lowChars: readonly number[];
}

/** 版面上的一块（方案 6.2 第 3 步），按读的先后排。`lines` 都是行在这一页结果里的下标。 */
export type OcrBlock =
  | {
      readonly kind: 'paragraph';
      readonly lines: readonly number[];
      /** 各行接成一段的文字（识别库接好的） */
      readonly text: string;
    }
  | OcrTable;

/** 画了表格线的表格。 */
export interface OcrTable {
  readonly kind: 'table';
  /** 外框 */
  readonly quad: OcrQuad;
  readonly rows: number;
  readonly columns: number;
  /** 按行、再按列排；合并的格子只出现一次 */
  readonly cells: readonly OcrTableCell[];
}

/** 表格里的一格。 */
export interface OcrTableCell {
  /** 左上角在第几行、第几列，从 0 起 */
  readonly row: number;
  readonly column: number;
  readonly rowSpan: number;
  readonly columnSpan: number;
  readonly quad: OcrQuad;
  /** 这一格里的行，按读的先后；空格子是空的 */
  readonly lines: readonly number[];
  /** 这一格的文字，几段之间换行 */
  readonly text: string;
}

/** 盖在页面上的一个印章。 */
export interface OcrStamp {
  readonly quad: OcrQuad;
  readonly shape: OcrStampShape;
  readonly ink: OcrStampInk;
  /** 印章里的字（用印泥盖上去的行），不在任何一块里 */
  readonly lines: readonly number[];
}

/** 一页的识别状态。 */
export type OcrPageState =
  | { readonly status: 'running'; readonly language: OcrLanguage }
  | {
      readonly status: 'done';
      readonly language: OcrLanguage;
      readonly lines: readonly OcrLine[];
      /** 版面：段落和表格，按读的先后。每一行恰好在一个段落、一个格子或者一个印章里 */
      readonly blocks: readonly OcrBlock[];
      /** 页面上的印章，从上到下 */
      readonly stamps: readonly OcrStamp[];
      /** 从发出请求到拿到结果的毫秒数 */
      readonly elapsedMs: number;
      /** 结果取自识别缓存（这一页的样子以前识别过），没有重新识别 */
      readonly cached?: boolean;
      /** 识别之后这一页又改过：行框可能对不上了 */
      readonly stale: boolean;
      /** 这一页看起来放倒了：照现在显示的样子再顺时针转这么多度就正了。正着的、定不下来的没有 */
      readonly turn?: PageTurn;
      /** 转正以后还歪多少度，顺时针歪是正的。歪得不到 0.3°、超过 15°、定不下来的没有 */
      readonly skew?: number;
    }
  | { readonly status: 'failed'; readonly language: OcrLanguage; readonly message: string };

/** 识别完了的一页。 */
export type OcrPageDone = Extract<OcrPageState, { status: 'done' }>;

/** 扫描页照现在显示的样子要顺时针再转几度才正。 */
export type PageTurn = 90 | 180 | 270;

/** 引擎给的识别结果（`ocr.page`）里的行、版面、印章，四点框换成页面坐标的点。 */
export function ocrContent(
  result: OcrPageResult,
): Pick<OcrPageDone, 'lines' | 'blocks' | 'stamps'> {
  const quad = ([a, b, c, d]: OcrPageResult['lines'][number]['quad']): OcrQuad => [
    { x: a[0], y: a[1] },
    { x: b[0], y: b[1] },
    { x: c[0], y: c[1] },
    { x: d[0], y: d[1] },
  ];
  return {
    lines: result.lines.map((line) => ({
      text: line.text,
      quad: quad(line.quad),
      confidence: line.confidence,
      lowConfidence: line.lowConfidence,
      chars: line.chars,
      lowChars: line.lowChars,
    })),
    blocks: result.blocks.map((block): OcrBlock =>
      block.kind === 'paragraph'
        ? block
        : {
            ...block,
            quad: quad(block.quad),
            cells: block.cells.map((cell) => ({ ...cell, quad: quad(cell.quad) })),
          },
    ),
    stamps: result.stamps.map((stamp) => ({ ...stamp, quad: quad(stamp.quad) })),
  };
}

/**
 * 后台自动识别（方案 6.2 第 5 步）：文档打开后，引擎认出的扫描页（没有文字层的）一页一页识别，
 * 先识别当前页。`checked` 为假时还在问引擎哪些页是扫描页，`scanPages` 会变多。
 */
export interface OcrAutoState {
  /** 要自动识别的页序号，从小到大 */
  readonly scanPages: readonly number[];
  readonly checked: boolean;
  readonly paused: boolean;
}

/** 扫描页里已经有结果（识别完或识别失败）的有几页。 */
export function autoOcrDone(
  auto: OcrAutoState,
  pages: Readonly<Record<number, OcrPageState>> | undefined,
): number {
  return auto.scanPages.filter((page) => {
    const status = pages?.[page]?.status;
    return status === 'done' || status === 'failed';
  }).length;
}

/**
 * 下一页自动识别哪一页：还没有识别过的扫描页里，当前页优先，然后是它后面的页，最后回头识别前面的页。
 * 识别过的（包括失败的、正在识别的）不再自动识别；都识别过了返回 null。
 */
export function nextAutoOcrPage(
  auto: OcrAutoState,
  pages: Readonly<Record<number, OcrPageState>> | undefined,
  currentPage: number,
): number | null {
  const waiting = auto.scanPages.filter((page) => !pages?.[page]);
  return waiting.find((page) => page >= currentPage) ?? waiting[0] ?? null;
}

// ---------- 版面的先后 ----------

/** 版面上按读的先后排的一节：一段、一张表格、一个印章。列表、查找、复制、写文字层都按它的先后。 */
export interface OcrSection {
  readonly kind: 'paragraph' | 'table' | 'stamp';
  /** 在 `blocks` 里是第几块（印章是 `stamps` 里第几个）。版面里漏掉的行自成一段，是 -1 */
  readonly index: number;
  /** 这一节里的行，按读的先后 */
  readonly lines: readonly number[];
  /** 查找时各自接起来找的几组行：段落、印章是一组，表格每格一组 */
  readonly groups: readonly (readonly number[])[];
}

/**
 * 一页按读的先后分成的几节：段落、表格照 `blocks`，印章排最后。每一行恰好出现一次：重复的、超出范围的下标不要，
 * 版面里漏掉的行（正常不会有）各自成段，排在段落、表格后面。
 */
export function ocrSections(result: OcrPageDone): readonly OcrSection[] {
  return pageIndex(result).sections;
}

/** 这一页各行按读的先后：段落、表格，最后印章。 */
export function ocrReadingOrder(result: OcrPageDone): number[] {
  return ocrSections(result).flatMap((section) => section.lines);
}

function buildSections({ lines, blocks, stamps }: OcrPageDone): OcrSection[] {
  const seen = new Set<number>();
  const take = (indices: readonly number[]) =>
    indices.filter((index) => {
      if (index < 0 || index >= lines.length || seen.has(index)) return false;
      seen.add(index);
      return true;
    });
  const one = (kind: 'paragraph' | 'stamp', index: number, taken: number[]): OcrSection => ({
    kind,
    index,
    lines: taken,
    groups: [taken],
  });
  const inBlocks = blocks.flatMap((block, index): OcrSection[] => {
    if (block.kind === 'table') {
      const groups = block.cells.map((cell) => take(cell.lines));
      return [{ kind: 'table', index, lines: groups.flat(), groups }];
    }
    const taken = take(block.lines);
    return taken.length > 0 ? [one('paragraph', index, taken)] : [];
  });
  const inStamps = stamps.map((stamp, index) => one('stamp', index, take(stamp.lines)));
  const missed = lines.flatMap((_, index) =>
    seen.has(index) ? [] : [one('paragraph', -1, [index])],
  );
  return [...inBlocks, ...missed, ...inStamps];
}

// ---------- 查找 ----------

/** 查找命中的一处。 */
export interface OcrMatch {
  readonly page: number;
  /** 这一页命中的第几处（从 0 起，按读的先后） */
  readonly nth: number;
  /** 命中的几截，按读的先后：跨行的一处在每一行上各有一截 */
  readonly parts: readonly OcrMatchPart[];
}

export interface OcrMatchPart {
  readonly line: number;
  /** 这一行的第几个字到第几个字（码位，不含 `to`） */
  readonly from: number;
  readonly to: number;
}

/**
 * 识别面板里现在指着的东西：查找的当前一处，或者点了列表里的一行、一张表格、一个印章。页面上另外描边。
 */
export type OcrFocus =
  | { readonly kind: 'match'; readonly page: number; readonly nth: number }
  | { readonly kind: 'line'; readonly page: number; readonly line: number }
  | { readonly kind: 'table'; readonly page: number; readonly block: number }
  | { readonly kind: 'stamp'; readonly page: number; readonly stamp: number };

/** 识别面板里的查找：画布标出所有命中的字，`focus` 那一处另外描边。 */
export interface OcrHighlight {
  readonly query: string;
  readonly focus: OcrFocus | null;
}

/** 这些字要和前一个字合起来做 NFKC：组合记号、半角的浊点和半浊点、谚文的中声和终声。 */
const JOINS_PREVIOUS = /[\p{M}\uFF9E\uFF9F\u1160-\u11FF]/u;
const SPACE = /\s/;

/** 归一成查找用的样子的文字，每个编码单元记着它原来是第几个字到第几个字（码位，不含 `to`）。 */
export interface FoldedText {
  readonly text: string;
  readonly from: readonly number[];
  readonly to: readonly number[];
}

/**
 * 查找时不管大小写、全角半角和空白：NFKC、转小写、去掉空白。NFKC 会把一个字变成几个（“㎏”成“kg”），也会把几个字
 * 合成一个（“ｶﾞ”成“ガ”），所以归一出来的每个单元记下它原来的位置。
 */
export function foldForSearch(source: string): FoldedText {
  let text = '';
  const from: number[] = [];
  const to: number[] = [];
  const add = (piece: string, start: number, end: number) => {
    for (let i = 0; i < piece.length; i++) {
      const unit = piece.charAt(i);
      if (SPACE.test(unit)) continue;
      text += unit;
      from.push(start);
      to.push(end);
    }
  };
  const points = Array.from(source);
  if (source.normalize('NFKC') === source) {
    // 本来就是归一好的（中文、英文大多如此）：逐字转小写就行
    points.forEach((point, index) => add(point.toLowerCase(), index, index + 1));
  } else {
    for (let start = 0; start < points.length;) {
      let end = start + 1;
      while (end < points.length && JOINS_PREVIOUS.test(points[end]!)) end++;
      add(points.slice(start, end).join('').normalize('NFKC').toLowerCase(), start, end);
      start = end;
    }
  }
  return { text, from, to };
}

/** 查找词归一后的样子：“ＮＯ. 123”能用“no.123”找到。 */
export function normalizeForSearch(text: string): string {
  return foldForSearch(text).text;
}

/** 一组行（一段、一格、一个印章）接起来归一后的文字，每个单元记着在哪一行、第几个字。 */
interface FoldedGroup extends FoldedText {
  readonly line: readonly number[];
}

function foldGroup(lines: readonly OcrLine[], group: readonly number[]): FoldedGroup {
  let text = '';
  const line: number[] = [];
  const from: number[] = [];
  const to: number[] = [];
  for (const index of group) {
    const folded = foldForSearch(lines[index]!.text);
    text += folded.text;
    for (let i = 0; i < folded.text.length; i++) line.push(index);
    from.push(...folded.from);
    to.push(...folded.to);
  }
  return { text, line, from, to };
}

/** 一页识别结果里反复要用的东西，算一次记着：版面的先后、归一好的文字、上一次的查找结果。 */
interface PageIndex {
  readonly lines: readonly OcrLine[];
  readonly blocks: readonly OcrBlock[];
  readonly stamps: readonly OcrStamp[];
  readonly sections: readonly OcrSection[];
  groups?: readonly FoldedGroup[];
  found?: { readonly needle: string; readonly page: number; readonly matches: readonly OcrMatch[] };
}

/** 按行的数组记：同一次识别的结果，标成过时换了状态对象也还是它。 */
const indexes = new WeakMap<readonly OcrLine[], PageIndex>();

function pageIndex(result: OcrPageDone): PageIndex {
  const cached = indexes.get(result.lines);
  if (cached && cached.blocks === result.blocks && cached.stamps === result.stamps) return cached;
  const { lines, blocks, stamps } = result;
  const index: PageIndex = { lines, blocks, stamps, sections: buildSections(result) };
  indexes.set(lines, index);
  return index;
}

/** 一页里命中 `query` 的各处，按读的先后；一行里有两处就是两处，跨行的一处算一处。 */
export function findPageMatches(
  page: number,
  state: OcrPageState | undefined,
  query: string,
): readonly OcrMatch[] {
  if (state?.status !== 'done') return [];
  const needle = normalizeForSearch(query);
  if (needle.length === 0) return [];
  const index = pageIndex(state);
  if (index.found?.needle === needle && index.found.page === page) return index.found.matches;
  index.groups ??= index.sections.flatMap((section) =>
    section.groups.map((group) => foldGroup(state.lines, group)),
  );
  const matches: OcrMatch[] = [];
  for (const group of index.groups) {
    for (
      let at = group.text.indexOf(needle);
      at >= 0;
      at = group.text.indexOf(needle, at + needle.length)
    ) {
      const parts: { line: number; from: number; to: number }[] = [];
      for (let i = at; i < at + needle.length; i++) {
        const line = group.line[i]!;
        const last = parts[parts.length - 1];
        if (last?.line === line) last.to = group.to[i]!;
        else parts.push({ line, from: group.from[i]!, to: group.to[i]! });
      }
      matches.push({ page, nth: matches.length, parts });
    }
  }
  index.found = { needle, page, matches };
  return matches;
}

/** 在识别出的文字里找 `query`，按页序、读的先后列出命中的各处。查找词是空的就什么也不返回。 */
export function findOcrMatches(
  pages: Readonly<Record<number, OcrPageState>> | undefined,
  query: string,
): OcrMatch[] {
  if (!pages || normalizeForSearch(query).length === 0) return [];
  return Object.keys(pages)
    .map(Number)
    .sort((a, b) => a - b)
    .flatMap((page) => findPageMatches(page, pages[page], query));
}

/**
 * 现在指着的在 `matches` 里是第几处（从 0 起）：查找的当前一处，或者点过的那一行上的第一处；都不是就是 -1。
 */
export function matchPosition(matches: readonly OcrMatch[], focus: OcrFocus | null): number {
  if (focus?.kind === 'match') {
    return matches.findIndex((match) => match.page === focus.page && match.nth === focus.nth);
  }
  if (focus?.kind === 'line') {
    return matches.findIndex(
      (match) => match.page === focus.page && match.parts.some((part) => part.line === focus.line),
    );
  }
  return -1;
}

// ---------- 标在页面上 ----------

/** 一行里第 `from` 个到第 `to` 个字（不含）的四点框：沿着上、下两条边按 `chars` 取。没有 `chars` 时是整行。 */
export function charRangeQuad(line: OcrLine, from: number, to: number): OcrQuad {
  const start = line.chars[from];
  const end = line.chars[to - 1];
  if (!start || !end || to <= from) return line.quad;
  const [a, b, c, d] = line.quad;
  const along = (p: Point, q: Point, s: number): Point => ({
    x: p.x + (q.x - p.x) * s,
    y: p.y + (q.y - p.y) * s,
  });
  return [along(a, b, start[0]), along(a, b, end[1]), along(d, c, end[1]), along(d, c, start[0])];
}

/** 一处命中在页面上的几截。 */
function matchQuads(result: OcrPageDone, match: OcrMatch): OcrQuad[] {
  return match.parts.flatMap(({ line, from, to }) => {
    const found = result.lines[line];
    return found ? [charRangeQuad(found, from, to)] : [];
  });
}

/** 点了列表里的一行、一张表格、一个印章：它在页面上的框和它的行。 */
function regionOf(
  result: OcrPageDone,
  focus: Exclude<OcrFocus, { kind: 'match' }>,
): { readonly quad: OcrQuad; readonly lines: readonly number[] } | null {
  if (focus.kind === 'line') {
    const line = result.lines[focus.line];
    return line ? { quad: line.quad, lines: [focus.line] } : null;
  }
  if (focus.kind === 'table') {
    const table = result.blocks[focus.block];
    return table?.kind === 'table'
      ? { quad: table.quad, lines: table.cells.flatMap((cell) => cell.lines) }
      : null;
  }
  const stamp = result.stamps[focus.stamp];
  return stamp ? { quad: stamp.quad, lines: stamp.lines } : null;
}

/**
 * 一页上要标出来的：`fill` 是填色的（查找命中的字），`outline` 是另外描边的（当前指着的那一处）。指着的是
 * 一行、一张表、一个印章而里面没有命中时，整块也填色。
 */
export function pageHighlight(
  page: number,
  state: OcrPageState | undefined,
  highlight: OcrHighlight,
): { readonly fill: OcrQuad[]; readonly outline: OcrQuad[] } {
  if (state?.status !== 'done') return { fill: [], outline: [] };
  const matches = findPageMatches(page, state, highlight.query);
  const fill = matches.flatMap((match) => matchQuads(state, match));
  const { focus } = highlight;
  if (!focus || focus.page !== page) return { fill, outline: [] };
  if (focus.kind === 'match') {
    const match = matches[focus.nth];
    return { fill, outline: match ? matchQuads(state, match) : [] };
  }
  const region = regionOf(state, focus);
  if (!region) return { fill, outline: [] };
  const hit = matches.some((match) => match.parts.some((part) => region.lines.includes(part.line)));
  if (!hit) fill.push(region.quad);
  return { fill, outline: [region.quad] };
}

/** 四点框的外接矩形。 */
export function quadBounds(quad: readonly Point[]): Rect {
  const xs = quad.map((p) => p.x);
  const ys = quad.map((p) => p.y);
  const x = Math.min(...xs);
  const y = Math.min(...ys);
  return { x, y, width: Math.max(...xs) - x, height: Math.max(...ys) - y };
}

// ---------- 复制 ----------

/** 一行一行的文字：一行一段，行与行之间换行。 */
export function ocrText(lines: readonly OcrLine[]): string {
  return lines.map((line) => line.text).join('\n');
}

/** 表格按行、列摆开：合并的格子只在左上角有字，其余留空。 */
function tableRows(table: OcrTable): string[][] {
  const rows = Array.from({ length: table.rows }, () =>
    Array.from({ length: table.columns }, () => ''),
  );
  for (const cell of table.cells) {
    const row = rows[cell.row];
    if (row && cell.column < row.length) row[cell.column] = cell.text;
  }
  return rows;
}

/** 格子里有制表符、换行、引号的，照 Excel 认得的写法整格加引号、里面的引号写两遍。 */
const quoteCell = (text: string) =>
  /[\t\r\n"]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;

/** 「复制表格」：一行一行，格子之间是制表符，贴进 Excel 就是一格一格的。 */
export function ocrTableText(table: OcrTable): string {
  return tableRows(table)
    .map((row) => row.map(quoteCell).join('\t'))
    .join('\n');
}

/**
 * 「复制本页文字」：按版面的先后，一段一行（用接好的文字）；表格一行一行、格子之间是制表符（格子里的换行换成
 * 空格）；印章里的字在最后。
 */
export function ocrPageText(result: OcrPageDone): string {
  return ocrSections(result)
    .flatMap((section) => {
      const block = section.kind === 'stamp' ? undefined : result.blocks[section.index];
      if (block?.kind === 'table') {
        return tableRows(block)
          .map((row) => row.map((text) => text.replace(/[\t\r\n]+/g, ' ')).join('\t'))
          .join('\n');
      }
      if (block) return block.text || [];
      return section.lines.map((index) => result.lines[index]!.text);
    })
    .join('\n');
}

// ---------- 写文字层 ----------

/**
 * 一条请求里最多给多少个字带位置。一次保存写的各页在一条请求里（合起来是一步撤销），一条最大 64 MB；带位置的字约
 * 20 字节一个，不带的约 3 字节。
 */
const MAX_PLACED_CHARS = 2_000_000;

/** 四舍五入到 `digits` 位小数：引擎给的单精度数在 JSON 里有十几位小数，用不着。 */
const rounded = (value: number, digits: number) => Number(value.toFixed(digits));

/**
 * 几页识别结果换成写文字层用的行：按读的先后（段落、表格，最后印章），四点框是页面坐标；每个字的位置有就一起给，
 * 引擎把看不见的字放在图上那个字的位置。几页合起来的字超过 `maxPlaced`（几百页密密麻麻的扫描件）就都不带位置，
 * 引擎按整行摆。
 */
export function ocrLayerLines(
  results: readonly OcrPageDone[],
  maxPlaced = MAX_PLACED_CHARS,
): OcrLayerLine[][] {
  let count = 0;
  for (const { lines } of results) for (const line of lines) count += line.chars.length;
  const placed = count <= maxPlaced;
  return results.map((result) =>
    ocrReadingOrder(result).map((index) => {
      const { text, quad, chars } = result.lines[index]!;
      const corner = ({ x, y }: Point): [number, number] => [rounded(x, 3), rounded(y, 3)];
      const [a, b, c, d] = quad;
      return {
        text,
        quad: [corner(a), corner(b), corner(c), corner(d)],
        ...(placed && chars.length > 0
          ? {
              chars: chars.map(([from, to]): [number, number] => [
                rounded(from, 4),
                rounded(to, 4),
              ]),
            }
          : {}),
      };
    }),
  );
}
