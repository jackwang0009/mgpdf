import { describe, expect, it } from 'vitest';
import {
  charRangeQuad,
  findOcrMatches,
  findPageMatches,
  foldForSearch,
  matchPosition,
  normalizeForSearch,
  ocrLayerLines,
  ocrPageText,
  ocrReadingOrder,
  ocrSections,
  ocrTableText,
  ocrText,
  pageHighlight,
  quadBounds,
} from './ocr';
import type { OcrPageState, OcrTable, OcrTableCell } from './ocr';
import { box, ocrDone, ocrLine } from './ocrFixtures';

const done = (...texts: string[]) => ocrDone(texts.map((text, i) => ocrLine(text, { y: 20 * i })));

/** 一页里命中的各处，写成 `行:起-止`，跨行的几截用 `+` 连起来。 */
const found = (state: OcrPageState, query: string) =>
  findPageMatches(0, state, query).map((match) =>
    match.parts.map((part) => `${part.line}:${part.from}-${part.to}`).join('+'),
  );

function cell(
  row: number,
  column: number,
  text: string,
  lines: number[],
  more: Partial<OcrTableCell> = {},
): OcrTableCell {
  return {
    row,
    column,
    rowSpan: 1,
    columnSpan: 1,
    quad: box(column * 100, row * 30, 100, 30),
    lines,
    text,
    ...more,
  };
}

describe('识别文字：查找', () => {
  it('不管大小写、全角半角和空白', () => {
    expect(normalizeForSearch('ＮＯ. 12 3')).toBe('no.123');
    expect(found(done('B/L ＮＯ. 123'), 'no.123')).toEqual(['0:4-11']);
    expect(found(done('B/L NO. 123'), 'ＬＮＯ')).toEqual(['0:2-6']);
  });

  it('归一后的位置对回原来的第几个字：全角、连字、一个变几个、几个合一个、代理对', () => {
    // “㎏”归一成“kg”：查 k、g、跨过它都落在这一个字上
    expect(found(done('净重5㎏装'), 'kg')).toEqual(['0:3-4']);
    expect(found(done('净重5㎏装'), 'g装')).toEqual(['0:3-5']);
    // 连字“ﬁ”归一成“fi”
    expect(found(done('ﬁle 名'), 'il')).toEqual(['0:0-2']);
    // 半角片假名和浊点合成一个
    expect(foldForSearch('ｶﾞｽ').text).toBe('ガス');
    expect(found(done('ｶﾞｽ管'), 'ガス')).toEqual(['0:0-3']);
    // 扩展区汉字是代理对，位置按码位数
    expect(found(done('𠀀重量'), '重')).toEqual(['0:1-2']);
    expect(found(done('重𠀀量'), '𠀀量')).toEqual(['0:1-3']);
  });

  it('一行里有几处就是几处', () => {
    expect(found(done('AB ab Ab'), 'ab')).toEqual(['0:0-2', '0:3-5', '0:6-8']);
    expect(found(done('aaaa'), 'aa')).toEqual(['0:0-2', '0:2-4']);
    expect(findPageMatches(0, done('ab ab'), 'ab').map((match) => match.nth)).toEqual([0, 1]);
  });

  it('跨行的词在一段、一格、一个印章里找得到，跨段、跨格的不算', () => {
    const lines = [
      ocrLine('货物的品名、数量和重'),
      ocrLine('量，如实申报。'),
      ocrLine('承运人按申'),
      ocrLine('报的重量收费'),
      ocrLine('合同专'),
      ocrLine('用章'),
    ];
    const state = ocrDone(lines, {
      blocks: [
        { kind: 'paragraph', lines: [0, 1], text: '货物的品名、数量和重量，如实申报。' },
        {
          kind: 'table',
          quad: box(0, 60, 200, 30),
          rows: 1,
          columns: 2,
          cells: [cell(0, 0, '承运人按申\n报的重量收费', [2, 3]), cell(0, 1, '', [])],
        },
      ],
      stamps: [{ quad: box(0, 100, 50, 50), shape: 'round', ink: 'red', lines: [4, 5] }],
    });
    expect(found(state, '重量')).toEqual(['0:9-10+1:0-1', '3:2-4']);
    expect(found(state, '申报')).toEqual(['1:4-6', '2:4-5+3:0-1']);
    expect(found(state, '专用章')).toEqual(['4:2-3+5:0-2']);
    // 段末和表格开头接不起来
    expect(found(state, '。承')).toEqual([]);
    expect(found(state, '费合')).toEqual([]);
  });

  it('按页序、读的先后列出；没识别完的页跳过；查找词是空的不返回', () => {
    const pages: Record<number, OcrPageState> = {
      3: done('SHIPPER 甲', '收货人'),
      1: done('shipper 乙'),
      2: { status: 'running', language: 'mixed' },
      4: { status: 'failed', language: 'english', message: '失败' },
    };
    expect(findOcrMatches(pages, 'Shipper').map(({ page, nth }) => [page, nth])).toEqual([
      [1, 0],
      [3, 0],
    ]);
    expect(findOcrMatches(pages, '  ')).toEqual([]);
    expect(findOcrMatches(undefined, 'a')).toEqual([]);
  });

  it('同一份识别结果换了页序号（插页、删页），命中的页号跟着换', () => {
    const state = done('ABC');
    expect(findPageMatches(0, state, 'b')[0]?.page).toBe(0);
    expect(findPageMatches(5, state, 'b')[0]?.page).toBe(5);
  });

  it('现在指着第几处：查找的当前一处，或者点过的那一行上的第一处', () => {
    const matches = findOcrMatches({ 0: done('a', 'a a'), 1: done('a') }, 'a');
    expect(matches).toHaveLength(4);
    expect(matchPosition(matches, { kind: 'match', page: 1, nth: 0 })).toBe(3);
    expect(matchPosition(matches, { kind: 'line', page: 0, line: 1 })).toBe(1);
    expect(matchPosition(matches, { kind: 'line', page: 1, line: 3 })).toBe(-1);
    expect(matchPosition(matches, { kind: 'table', page: 0, block: 0 })).toBe(-1);
    expect(matchPosition(matches, null)).toBe(-1);
  });
});

describe('识别文字：标在页面上', () => {
  it('按每个字的位置切行框，歪的、倒的行也对；没有位置的是整行', () => {
    const slanted = ocrLine('ABCD', {
      quad: [
        { x: 0, y: 0 },
        { x: 100, y: 10 },
        { x: 98, y: 30 },
        { x: -2, y: 20 },
      ],
    });
    expect(charRangeQuad(slanted, 0, 2)).toEqual([
      { x: 0, y: 0 },
      { x: 50, y: 5 },
      { x: 48, y: 25 },
      { x: -2, y: 20 },
    ]);
    // 倒着的行：读的方向从右往左，第一点在图像的右下
    const upsideDown = ocrLine('ABCD', {
      quad: [
        { x: 100, y: 24 },
        { x: 0, y: 24 },
        { x: 0, y: 10 },
        { x: 100, y: 10 },
      ],
    });
    expect(charRangeQuad(upsideDown, 1, 3)).toEqual([
      { x: 75, y: 24 },
      { x: 25, y: 24 },
      { x: 25, y: 10 },
      { x: 75, y: 10 },
    ]);
    const plain = ocrLine('ABCD', { chars: [] });
    expect(charRangeQuad(plain, 1, 3)).toBe(plain.quad);
  });

  it('查找命中只填命中的字，当前那一处描边；跨行的一处标两截', () => {
    const state = ocrDone([ocrLine('ab重'), ocrLine('量cd', { y: 30 })], {
      blocks: [{ kind: 'paragraph', lines: [0, 1], text: 'ab重量cd' }],
    });
    const highlight = { query: '重量', focus: { kind: 'match', page: 0, nth: 0 } } as const;
    const { fill, outline } = pageHighlight(0, state, highlight);
    expect(fill).toEqual([box(30, 10, 10, 14), box(10, 30, 10, 14)]);
    expect(outline).toEqual(fill);
    // 别的页上没有当前那一处
    expect(pageHighlight(1, state, highlight).outline).toEqual([]);
  });

  it('点了一行、一张表、一个印章：描边；里面没有命中时整块也填色', () => {
    const state = ocrDone([ocrLine('收货人'), ocrLine('甲公司', { y: 40 })], {
      blocks: [
        {
          kind: 'table',
          quad: box(5, 5, 200, 60),
          rows: 1,
          columns: 1,
          cells: [cell(0, 0, '收货人\n甲公司', [0, 1])],
        },
      ],
      stamps: [{ quad: box(100, 100, 40, 40), shape: 'round', ink: 'red', lines: [] }],
    });
    expect(
      pageHighlight(0, state, { query: '', focus: { kind: 'line', page: 0, line: 1 } }),
    ).toEqual({ fill: [state.lines[1]!.quad], outline: [state.lines[1]!.quad] });
    expect(
      pageHighlight(0, state, { query: '公司', focus: { kind: 'table', page: 0, block: 0 } }),
    ).toEqual({ fill: [box(20, 40, 20, 14)], outline: [box(5, 5, 200, 60)] });
    expect(
      pageHighlight(0, state, { query: '', focus: { kind: 'stamp', page: 0, stamp: 0 } }),
    ).toEqual({ fill: [box(100, 100, 40, 40)], outline: [box(100, 100, 40, 40)] });
  });

  it('四点框的外接矩形', () => {
    const line = ocrLine('x', {
      quad: [
        { x: 10, y: 10 },
        { x: 50, y: 12 },
        { x: 48, y: 30 },
        { x: 8, y: 28 },
      ],
    });
    expect(quadBounds(line.quad)).toEqual({ x: 8, y: 10, width: 42, height: 20 });
  });
});

describe('识别文字：版面的先后', () => {
  it('段落、表格照版面，印章排最后；每一行恰好出现一次', () => {
    const lines = ['a', 'b', 'c', 'd', 'e', 'f'].map((text) => ocrLine(text));
    const state = ocrDone(lines, {
      blocks: [
        { kind: 'paragraph', lines: [2], text: 'c' },
        {
          kind: 'table',
          quad: box(0, 0, 10, 10),
          rows: 1,
          columns: 2,
          cells: [cell(0, 0, 'b', [1]), cell(0, 1, 'e', [4, 2, 99])],
        },
      ],
      stamps: [{ quad: box(0, 0, 1, 1), shape: 'oval', ink: 'blue', lines: [0] }],
    });
    // 3、5 是版面里漏掉的行：各自成段，排在段落、表格后面，印章前面
    expect(ocrReadingOrder(state)).toEqual([2, 1, 4, 3, 5, 0]);
    expect(ocrSections(state).map(({ kind, index, lines }) => [kind, index, lines])).toEqual([
      ['paragraph', 0, [2]],
      ['table', 1, [1, 4]],
      ['paragraph', -1, [3]],
      ['paragraph', -1, [5]],
      ['stamp', 0, [0]],
    ]);
  });
});

describe('识别文字：复制', () => {
  const table: OcrTable = {
    kind: 'table',
    quad: box(0, 0, 300, 90),
    rows: 3,
    columns: 3,
    cells: [
      cell(0, 0, '货物明细', [], { columnSpan: 3 }),
      cell(1, 0, '机器\n配件', [], { rowSpan: 2 }),
      cell(1, 1, '12" 管', []),
      cell(1, 2, 'A\tB', []),
      cell(2, 1, '', []),
      cell(2, 2, '215 KG', []),
    ],
  };

  it('一行一段', () => {
    expect(ocrText([ocrLine('第一行'), ocrLine('第二行')])).toBe('第一行\n第二行');
  });

  it('复制表格：制表符分开，换行、制表符、引号照 Excel 的写法加引号，合并的格子只在左上角有字', () => {
    expect(ocrTableText(table)).toBe(
      ['货物明细\t\t', '"机器\n配件"\t"12"" 管"\t"A\tB"', '\t\t215 KG'].join('\n'),
    );
  });

  it('复制本页文字：段落用接好的文字，表格一行一行、格子里的换行换成空格，印章里的字在最后', () => {
    const lines = ['发货人应当如实申', '报。', '上海某某公司'].map((text) => ocrLine(text));
    const state = ocrDone(lines, {
      blocks: [{ kind: 'paragraph', lines: [0, 1], text: '发货人应当如实申报。' }, table],
      stamps: [{ quad: box(0, 0, 1, 1), shape: 'round', ink: 'red', lines: [2] }],
    });
    expect(ocrPageText(state)).toBe(
      [
        '发货人应当如实申报。',
        '货物明细\t\t',
        '机器 配件\t12" 管\tA B',
        '\t\t215 KG',
        '上海某某公司',
      ].join('\n'),
    );
  });
});

describe('识别文字：几百页都识别过了', () => {
  it('200 页、每页 60 行，逐字输入查找不卡', () => {
    const pages: Record<number, OcrPageState> = {};
    for (let page = 0; page < 200; page++) {
      pages[page] = ocrDone(
        Array.from({ length: 60 }, (_, i) =>
          ocrLine(`第 ${page + 1} 页第 ${i + 1} 行 SHIPPER: MAGPDF LOGISTICS 货运代理 ＮＯ.${i}`),
        ),
      );
    }
    const time = (query: string) => {
      const started = performance.now();
      const matches = findOcrMatches(pages, query);
      return { elapsed: performance.now() - started, count: matches.length };
    };
    // 第一次要把 12000 行归一好；之后只找
    const first = time('s');
    const typed = ['sh', 'shi', 'shipper', '货运', 'no.5', 'e'].map(time);
    console.log(
      `200 页 × 60 行：第一次查找 ${first.elapsed.toFixed(1)} ms（${first.count} 处），之后每次 ` +
        typed.map((t) => `${t.elapsed.toFixed(1)} ms（${t.count} 处）`).join('、'),
    );
    expect(typed[2]!.count).toBe(12_000);
    // 放得很宽：只挡住每敲一个字都重新归一一遍那种慢法
    expect(first.elapsed).toBeLessThan(3000);
    for (const { elapsed } of typed) expect(elapsed).toBeLessThan(500);
  });
});

describe('写文字层的行', () => {
  const f32 = Math.fround;
  const line = ocrLine('收货', {
    quad: box(f32(10.1), f32(20.2), f32(30.3), 14),
    chars: [
      [0, f32(0.4999)],
      [f32(0.4999), 1],
    ],
  });

  it('坐标只留几位小数：单精度数不写出十几位', () => {
    const sent = ocrLayerLines([ocrDone([line])])[0]![0]!;
    expect(sent.chars).toEqual([
      [0, 0.4999],
      [0.4999, 1],
    ]);
    expect(JSON.stringify(sent.quad)).toBe('[[10.1,20.2],[40.4,20.2],[40.4,34.2],[10.1,34.2]]');
  });

  it('几页合起来的字太多：都不带位置，按整行摆；刚好到上限还带', () => {
    const pages = [ocrDone([line]), ocrDone([line, line])];
    expect(
      ocrLayerLines(pages, 6)
        .flat()
        .map((l) => l.chars?.length),
    ).toEqual([2, 2, 2]);
    const plain = ocrLayerLines(pages, 5);
    expect(plain.map((lines) => lines.length)).toEqual([1, 2]);
    expect(plain.flat().every((l) => !('chars' in l) && l.text === '收货')).toBe(true);
  });
});
