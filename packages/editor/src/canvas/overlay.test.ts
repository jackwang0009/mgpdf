import { metrics, palette, themes } from '@magpdf/ui';
import { describe, expect, it } from 'vitest';
import { badgeRect, drawOverlay } from './overlay';
import type { OverlayScene } from './overlay';

/** 只记下画了什么的 2D 上下文。 */
function recordingContext() {
  const calls: string[] = [];
  const ctx = new Proxy(
    {},
    {
      get:
        (_target, name: string) =>
        (..._args: unknown[]) => {
          calls.push(name);
          return name === 'measureText' ? { width: 30 } : undefined;
        },
      set: () => true,
    },
  ) as unknown as CanvasRenderingContext2D;
  const count = (name: string) => calls.filter((call) => call === name).length;
  return { ctx, count };
}

function scene(overrides: Partial<OverlayScene>): OverlayScene {
  return {
    viewport: { width: 800, height: 600 },
    devicePixelRatio: 1,
    rulers: false,
    rulerOrigin: { x: 0, y: 0 },
    pxPerUnit: 4,
    pointer: null,
    pages: [],
    ocrMatches: [],
    ocrFocus: [],
    hover: null,
    selected: [],
    selectionBox: null,
    scope: null,
    handles: true,
    marquee: null,
    zoomRect: null,
    crop: null,
    preview: [],
    fields: [],
    badges: [],
    boxPreview: null,
    shape: null,
    rotation: null,
    scrollbars: { vertical: null, horizontal: null },
    statsText: null,
    ...overrides,
  };
}

describe('叠加层：选框', () => {
  const box = { x: 100, y: 100, width: 200, height: 80 };

  it('选区能修改时，选框上有 8 个白底控制点', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({ selectionBox: box }));
    expect(count('fillRect')).toBe(metrics.handleCount);
    // 选框自己一笔，每个控制点描一圈边
    expect(count('strokeRect')).toBe(1 + metrics.handleCount);
  });

  it('选区不能修改时（只能叠加内容的页），只画选框，不画控制点', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({ selectionBox: box, handles: false }));
    expect(count('fillRect')).toBe(0);
    expect(count('strokeRect')).toBe(1);
  });

  it('没有选区时什么都不画', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({}));
    expect(count('fillRect')).toBe(0);
    expect(count('strokeRect')).toBe(0);
  });
});

describe('叠加层：自由变换的框', () => {
  const corners = [
    { x: 100, y: 100 },
    { x: 300, y: 120 },
    { x: 290, y: 200 },
    { x: 90, y: 180 },
  ];
  const handles = corners.concat(corners);

  it('框描一圈、控制点填白、参考点画圆圈', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(
      ctx,
      scene({ frame: { corners, handles, pivot: { x: 195, y: 150 }, angle: null } }),
    );
    expect(count('fillRect')).toBe(handles.length);
    expect(count('strokeRect')).toBe(handles.length);
    expect(count('arc')).toBe(1);
    // 框一笔、圆圈一笔、十字一笔
    expect(count('stroke')).toBe(3);
    expect(count('fillText')).toBe(0);
  });

  it('转着的时候框上方标角度；预览里的对象描虚线框', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(
      ctx,
      scene({ frame: { corners, handles: [], pivot: null, angle: 12.5 }, quads: [corners] }),
    );
    expect(count('arc')).toBe(0);
    expect(count('stroke')).toBe(2);
    expect(count('fillText')).toBe(1);
  });
});

describe('叠加层：识别文字的查找高亮', () => {
  const quad = (x: number) => [
    { x, y: 10 },
    { x: x + 50, y: 10 },
    { x: x + 50, y: 30 },
    { x, y: 30 },
  ];

  it('命中的字各填一次，当前那一处另外描边，跨行的几截各描一次', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({ ocrMatches: [quad(10), quad(100)], ocrFocus: [quad(100)] }));
    expect(count('fill')).toBe(2);
    expect(count('stroke')).toBe(1);
  });

  it('跨行的当前一处：几截各描一次', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({ ocrFocus: [quad(10), quad(100)] }));
    expect(count('fill')).toBe(0);
    expect(count('stroke')).toBe(2);
  });

  it('没有在查找时不画', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({}));
    expect(count('fill')).toBe(0);
    expect(count('stroke')).toBe(0);
  });
});

describe('叠加层：套打字段', () => {
  const rect = { x: 100, y: 100, width: 200, height: 80 };

  it('每个字段描一圈框', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(
      ctx,
      scene({
        fields: [
          { rect, kind: 'box' },
          { rect, kind: 'overflow' },
          { rect, kind: 'order' },
        ],
      }),
    );
    expect(count('strokeRect')).toBe(3);
  });

  it('“填写”页正在填的那一格：淡淡填上，再描一圈', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({ fields: [{ rect, kind: 'current' }] }));
    expect(count('fillRect')).toBe(1);
    expect(count('strokeRect')).toBe(1);
  });

  it('序号徽章写上序号', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(
      ctx,
      scene({
        badges: [
          { x: 100, y: 100, number: 1, clicked: true },
          { x: 100, y: 200, number: 2, clicked: false },
        ],
      }),
    );
    expect(count('roundRect')).toBe(2);
    expect(count('fillText')).toBe(2);
  });

  it('徽章在字段左上角里面，序号位数多时宽一点', () => {
    expect(badgeRect({ x: 10.4, y: 20 }, 7)).toEqual({ x: 10, y: 20, width: 18, height: 18 });
    expect(badgeRect({ x: 0, y: 0 }, 100).width).toBeGreaterThan(18);
  });

  it('拖着的框画虚线框', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(ctx, scene({ boxPreview: rect }));
    expect(count('setLineDash')).toBeGreaterThanOrEqual(2);
    expect(count('strokeRect')).toBe(1);
  });
});

describe('叠加层：编号检查', () => {
  it('每个框一条虚线描边，画完线型复原；没有时什么也不多画', () => {
    const quad = [
      { x: 10, y: 10 },
      { x: 60, y: 14 },
      { x: 59, y: 26 },
      { x: 9, y: 22 },
    ];
    const none = recordingContext();
    drawOverlay(none.ctx, scene({}));
    const marked = recordingContext();
    drawOverlay(marked.ctx, scene({ numberMarks: [quad, quad] }));
    expect(marked.count('stroke') - none.count('stroke')).toBe(2);
    expect(marked.count('setLineDash') - none.count('setLineDash')).toBe(2);
    expect(marked.count('fill')).toBe(none.count('fill'));
  });
});

describe('叠加层：界面灰度', () => {
  /** 记下填过、描过哪些颜色。 */
  function colorsUsed(overrides: Partial<OverlayScene>) {
    const fill = new Set<string>();
    const stroke = new Set<string>();
    const ctx = new Proxy(
      {},
      {
        get: (_target, name: string) => () => (name === 'measureText' ? { width: 30 } : undefined),
        set: (_target, name: string, value: unknown) => {
          if (name === 'fillStyle') fill.add(String(value));
          if (name === 'strokeStyle') stroke.add(String(value));
          return true;
        },
      },
    ) as unknown as CanvasRenderingContext2D;
    drawOverlay(ctx, scene(overrides));
    return { fill, stroke, all: new Set([...fill, ...stroke]) };
  }

  const chrome = {
    rulers: true,
    scrollbars: { vertical: { x: 790, y: 0, width: 6, height: 100 }, horizontal: null },
    statsText: '帧时间',
  };

  it('标尺、帧时间、滚动条照现在这一档的颜色画', () => {
    const light = themes['dark-4'];
    const { all } = colorsUsed({ ...chrome, colors: light });
    for (const key of ['panel', 'separator', 'textMuted', 'rulerTick', 'shell', 'text'] as const) {
      expect(all, key).toContain(light[key]);
    }
    expect(all).not.toContain(palette.panel);
    // 不给时按默认那套
    expect(colorsUsed(chrome).all).toContain(palette.panel);
  });

  it('画在纸面上的字段框不跟灰度走', () => {
    const rect = { x: 100, y: 100, width: 200, height: 80 };
    const { stroke } = colorsUsed({
      colors: themes['dark-4'],
      fields: [
        { rect, kind: 'box' },
        { rect, kind: 'overflow' },
      ],
    });
    expect([...stroke].filter((color) => color.startsWith('#'))).toEqual([
      palette.textMuted,
      palette.danger,
    ]);
  });
});

describe('叠加层：裁剪框', () => {
  it('页面上框外的部分压暗（一次奇偶填充），框描一圈边', () => {
    const { ctx, count } = recordingContext();
    drawOverlay(
      ctx,
      scene({
        crop: {
          page: { x: 50, y: 40, width: 400, height: 500 },
          rect: { x: 100, y: 100, width: 200, height: 80 },
        },
      }),
    );
    expect(count('fill')).toBe(1);
    expect(count('rect')).toBeGreaterThanOrEqual(2);
    expect(count('strokeRect')).toBe(1);
  });
});

describe('叠加层：形状工具拖着画的形状', () => {
  const shape = {
    kind: 'rect' as const,
    from: { x: 100, y: 100 },
    to: { x: 40, y: 60 },
    fill: '#ff0000',
    stroke: '#000000',
    lineWidth: 2,
    dash: [] as readonly number[],
    dotted: false,
    radius: 0,
  };

  it('照形状画：矩形、圆角矩形、椭圆、直线；直线不填充', () => {
    for (const [kind, call] of [
      ['rect', 'rect'],
      ['roundRect', 'roundRect'],
      ['ellipse', 'ellipse'],
      ['line', 'lineTo'],
    ] as const) {
      const { ctx, count } = recordingContext();
      drawOverlay(ctx, scene({ shape: { ...shape, kind, radius: 4 } }));
      expect(count(call)).toBeGreaterThanOrEqual(1);
      expect(count('fill')).toBe(kind === 'line' ? 0 : 1);
      expect(count('stroke')).toBe(1);
    }
  });

  it('“无填充”“无描边”时不画那一样', () => {
    const noFill = recordingContext();
    drawOverlay(noFill.ctx, scene({ shape: { ...shape, fill: null } }));
    expect(noFill.count('fill')).toBe(0);
    const noStroke = recordingContext();
    drawOverlay(noStroke.ctx, scene({ shape: { ...shape, stroke: null } }));
    expect(noStroke.count('stroke')).toBe(0);
    expect(noStroke.count('fill')).toBe(1);
  });
});

describe('叠加层：进到编组里面时别的对象变淡', () => {
  it('这一页盖一层，成员处挖空（往外取整）；画在页面描边前面', () => {
    const calls: [string, readonly unknown[]][] = [];
    const ctx = new Proxy(
      {},
      {
        get:
          (_target, name: string) =>
          (...args: unknown[]) => {
            calls.push([name, args]);
          },
        set: () => true,
      },
    ) as unknown as CanvasRenderingContext2D;
    const page = { x: 50, y: 40, width: 600, height: 500 };
    drawOverlay(
      ctx,
      scene({
        pages: [page],
        dim: { page, holes: [{ x: 100.4, y: 80.6, width: 30, height: 10 }], quads: [] },
      }),
    );
    const names = calls.map(([name]) => name);
    expect(calls.filter(([name]) => name === 'fillRect')).toEqual([
      ['fillRect', [50, 40, 600, 500]],
    ]);
    expect(calls.filter(([name]) => name === 'clearRect').at(-1)).toEqual([
      'clearRect',
      [100, 80, 31, 11],
    ]);
    expect(names.indexOf('fillRect')).toBeLessThan(names.indexOf('strokeRect'));
  });
});

describe('叠加层：对象记号', () => {
  it('红圆点画圆、黄三角画三角、锁和叹号画圆底加图形', () => {
    const { ctx, count } = recordingContext();
    const center = { x: 100, y: 100 };
    drawOverlay(
      ctx,
      scene({
        marks: (['error', 'warning', 'tooNew', 'modified'] as const).map((kind) => ({
          center,
          kind,
        })),
      }),
    );
    // 红点、锁底、叹号底各一个圆，锁梁一段弧
    expect(count('arc')).toBe(4);
    // 三角里的叹号两块、叹号两块、锁身一块
    expect(count('fillRect')).toBe(5);
  });
});
