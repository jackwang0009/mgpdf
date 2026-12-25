// @vitest-environment jsdom
import { MAX_IMAGE_FILE_BYTES } from '@magpdf/protocol';
import { describe, expect, it, vi } from 'vitest';
import { format, t } from '../i18n';
import { jpegHeader, pngHeader } from './stampExtractFixtures';
import {
  BOX_MIN,
  MAX_SOURCE_PIXELS,
  boxAround,
  boxFromPoints,
  boxPageRect,
  boxPixelRect,
  centeredBox,
  checkSourceFile,
  clampPoint,
  dataUrlToBlob,
  isUsableBox,
  moveBox,
  isRegionTooLarge,
  regionDpi,
  resizeBox,
  stripExtension,
} from './stampSource';
import type { BoxHandle, NormalBox } from './stampSource';

const BOX: NormalBox = { x: 0.2, y: 0.3, width: 0.4, height: 0.3 };

/** 读出 Blob 里的字节。 */
function bytesOf(blob: Blob): Promise<number[]> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve([...new Uint8Array(reader.result as ArrayBuffer)]);
    reader.onerror = () => reject(reader.error);
    reader.readAsArrayBuffer(blob);
  });
}

describe('框：画、挪、拉', () => {
  it('点限制在图里；两点拉出的框不分先后、出了图的部分切掉', () => {
    expect(clampPoint({ x: -0.2, y: 1.4 })).toEqual({ x: 0, y: 1 });
    expect(boxFromPoints({ x: 0.6, y: 0.7 }, { x: 0.2, y: 0.1 })).toEqual({
      x: 0.2,
      y: 0.1,
      width: expect.closeTo(0.4, 9),
      height: expect.closeTo(0.6, 9),
    });
    expect(boxFromPoints({ x: 0.5, y: 0.5 }, { x: 2, y: -1 })).toEqual({
      x: 0.5,
      y: 0,
      width: 0.5,
      height: 0.5,
    });
  });

  it('包住认出来的印章：四边各放宽长边的 8%，出了页面的切掉，太小的放大', () => {
    const around = (x: number, y: number, width: number, height: number) =>
      boxAround(
        [
          { x, y },
          { x: x + width, y },
          { x: x + width, y: y + height },
          { x, y: y + height },
        ],
        600,
        800,
      );
    expect(around(300, 400, 100, 50)).toEqual({
      x: expect.closeTo(292 / 600, 9),
      y: expect.closeTo(392 / 800, 9),
      width: expect.closeTo(116 / 600, 9),
      height: expect.closeTo(66 / 800, 9),
    });
    expect(around(0, 0, 100, 100)).toEqual({
      x: 0,
      y: 0,
      width: expect.closeTo(108 / 600, 9),
      height: expect.closeTo(108 / 800, 9),
    });
    const tiny = around(599, 799, 1, 1);
    expect(isUsableBox(tiny)).toBe(true);
    expect(tiny.x + tiny.width).toBeLessThanOrEqual(1);
    expect(tiny.y + tiny.height).toBeLessThanOrEqual(1);
  });

  it('够不够大：每个方向都不小于最小值', () => {
    expect(isUsableBox({ x: 0, y: 0, width: BOX_MIN, height: BOX_MIN })).toBe(true);
    expect(isUsableBox({ x: 0, y: 0, width: BOX_MIN / 2, height: 0.5 })).toBe(false);
    expect(isUsableBox({ x: 0, y: 0, width: 0.5, height: 0 })).toBe(false);
  });

  it('平移：大小不变，推到图边就停', () => {
    expect(moveBox(BOX, 0.1, -0.1)).toEqual({
      x: expect.closeTo(0.3, 9),
      y: expect.closeTo(0.2, 9),
      width: 0.4,
      height: 0.3,
    });
    expect(moveBox(BOX, 5, 5)).toEqual({ x: 0.6, y: 0.7, width: 0.4, height: 0.3 });
    expect(moveBox(BOX, -5, -5)).toEqual({ x: 0, y: 0, width: 0.4, height: 0.3 });
  });

  it('八个手柄：手柄对着的边跟着动，另一侧不动', () => {
    const left = BOX.x;
    const right = BOX.x + BOX.width;
    const top = BOX.y;
    const bottom = BOX.y + BOX.height;
    const edges = (box: NormalBox) => ({
      left: box.x,
      right: box.x + box.width,
      top: box.y,
      bottom: box.y + box.height,
    });
    const cases: [BoxHandle, number, number, Partial<ReturnType<typeof edges>>][] = [
      ['w', 0.1, 0.1, { left: left + 0.1 }],
      ['e', 0.1, 0.1, { right: right + 0.1 }],
      ['n', 0.1, 0.1, { top: top + 0.1 }],
      ['s', 0.1, 0.1, { bottom: bottom + 0.1 }],
      ['nw', 0.1, 0.05, { left: left + 0.1, top: top + 0.05 }],
      ['ne', 0.1, 0.05, { right: right + 0.1, top: top + 0.05 }],
      ['sw', 0.1, 0.05, { left: left + 0.1, bottom: bottom + 0.05 }],
      ['se', 0.1, 0.05, { right: right + 0.1, bottom: bottom + 0.05 }],
    ];
    for (const [handle, dx, dy, changed] of cases) {
      const got = edges(resizeBox(BOX, handle, dx, dy));
      const want = { left, right, top, bottom, ...changed };
      expect(got.left).toBeCloseTo(want.left, 9);
      expect(got.right).toBeCloseTo(want.right, 9);
      expect(got.top).toBeCloseTo(want.top, 9);
      expect(got.bottom).toBeCloseTo(want.bottom, 9);
    }
  });

  it('拉过了对面的边：停在最小宽高，不翻过去；拉出图外：停在图边', () => {
    const wide = resizeBox(BOX, 'w', 5, 0);
    expect(wide.width).toBeCloseTo(BOX_MIN, 9);
    expect(wide.x + wide.width).toBeCloseTo(0.6, 9);
    const high = resizeBox(BOX, 's', 0, -5);
    expect(high.height).toBeCloseTo(BOX_MIN, 9);
    expect(high.y).toBe(0.3);
    expect(resizeBox(BOX, 'se', 5, 5)).toEqual({
      x: 0.2,
      y: 0.3,
      width: expect.closeTo(0.8, 9),
      height: expect.closeTo(0.7, 9),
    });
    expect(resizeBox(BOX, 'nw', -5, -5)).toEqual({
      x: 0,
      y: 0,
      width: expect.closeTo(0.6, 9),
      height: expect.closeTo(0.6, 9),
    });
  });

  it('键盘放第一个框：在正中，图再长再宽，框在像素上都是正方形', () => {
    expect(centeredBox(0.6, 1)).toEqual({ x: 0.2, y: 0.2, width: 0.6, height: 0.6 });
    const wide = centeredBox(0.6, 2); // 宽是高的 2 倍
    expect(wide.height).toBe(0.6);
    expect(wide.width).toBeCloseTo(0.3, 9);
    expect(wide.x).toBeCloseTo(0.35, 9);
    expect(wide.y).toBeCloseTo(0.2, 9);
    const tall = centeredBox(0.6, 0.5); // 高是宽的 2 倍
    expect(tall.width).toBe(0.6);
    expect(tall.height).toBeCloseTo(0.3, 9);
    expect(tall.x).toBeCloseTo(0.2, 9);
    expect(tall.y).toBeCloseTo(0.35, 9);
  });
});

describe('框换算成像素和 pt', () => {
  it('像素范围：四舍五入取整，至少 1×1，不出图', () => {
    expect(boxPixelRect({ x: 0.25, y: 0.2, width: 0.5, height: 0.6 }, 480, 480)).toEqual({
      x: 120,
      y: 96,
      width: 240,
      height: 288,
    });
    // 33.3 → 33，66.6 → 67
    expect(boxPixelRect({ x: 0.333, y: 0.333, width: 0.333, height: 0.333 }, 100, 100)).toEqual({
      x: 33,
      y: 33,
      width: 34,
      height: 34,
    });
    // 小到不足一个像素：补成 1×1
    expect(boxPixelRect({ x: 0.5, y: 0.5, width: 0.001, height: 0.001 }, 100, 100)).toEqual({
      x: 50,
      y: 50,
      width: 1,
      height: 1,
    });
    // 贴着右下角：不超出
    expect(boxPixelRect({ x: 1, y: 1, width: 0, height: 0 }, 100, 50)).toEqual({
      x: 99,
      y: 49,
      width: 1,
      height: 1,
    });
    expect(boxPixelRect({ x: 0, y: 0, width: 1, height: 1 }, 7, 5)).toEqual({
      x: 0,
      y: 0,
      width: 7,
      height: 5,
    });
  });

  it('页面上的范围：页面显示宽高乘上比例（pt）', () => {
    const rect = boxPageRect({ x: 0.25, y: 0.5, width: 0.5, height: 0.25 }, 600, 800);
    expect(rect).toEqual({ x: 150, y: 400, width: 300, height: 200 });
  });

  it('截图分辨率：默认 400；长边超过 1600 像素时调低到不超过 1600；不低于 72；总是整数', () => {
    expect(regionDpi({ x: 0, y: 0, width: 60, height: 80 })).toBe(400);
    // 288 pt 按 400 dpi 正好 1600 像素
    expect(regionDpi({ x: 0, y: 0, width: 288, height: 100 })).toBe(400);
    expect(regionDpi({ x: 0, y: 0, width: 300, height: 480 })).toBe(240);
    expect(regionDpi({ x: 0, y: 0, width: 480, height: 100 })).toBe(240);
    // 800 pt 画成 1600 像素是 144 dpi
    expect(regionDpi({ x: 0, y: 0, width: 800, height: 800 })).toBe(144);
    // 再大就不低于 72
    expect(regionDpi({ x: 0, y: 0, width: 1600, height: 1600 })).toBe(72);
    expect(regionDpi({ x: 0, y: 0, width: 10000, height: 10000 })).toBe(72);
    // 空的框：用默认值
    expect(regionDpi({ x: 0, y: 0, width: 0, height: 0 })).toBe(400);
    // 画出来的长边最多 1600 像素（引擎四舍五入）；分辨率是整数，`render.region` 不收小数
    for (const size of [100, 289, 333.3, 336.8, 673.6, 777, 1234.5]) {
      const dpi = regionDpi({ x: 0, y: 0, width: size, height: size / 2 });
      expect(Number.isInteger(dpi)).toBe(true);
      expect(Math.round((size * dpi) / 72)).toBeLessThanOrEqual(1600);
    }
    // A4 页上框 80%：高 673.6 pt，正好 1600 像素要 171.02 dpi
    expect(regionDpi({ x: 60, y: 84, width: 476, height: 673.6 })).toBe(171);
  });

  it('画出来超过 1600 万像素的框太大：引擎不肯画', () => {
    const square = (size: number) => ({ x: 0, y: 0, width: size, height: size });
    expect(isRegionTooLarge(square(4000), 72)).toBe(false);
    expect(isRegionTooLarge(square(4001), 72)).toBe(true);
    expect(isRegionTooLarge(square(800), 144)).toBe(false);
  });

  it('文件名去掉最后的扩展名；没有扩展名、点在开头的原样', () => {
    expect(stripExtension('公章.png')).toBe('公章');
    expect(stripExtension('单位公章.2024.jpeg')).toBe('单位公章.2024');
    expect(stripExtension('公章')).toBe('公章');
    expect(stripExtension('.hidden')).toBe('.hidden');
  });
});

describe('检查选的文件', () => {
  const file = (bytes: Uint8Array<ArrayBuffer>, name = '图.png') => new File([bytes], name);

  it('PNG、JPEG 的文件头认得，像素数在上限内就行', async () => {
    await expect(checkSourceFile(file(pngHeader(1200, 800)))).resolves.toBeUndefined();
    await expect(
      checkSourceFile(file(jpegHeader(4000, 3000), '照片.jpg')),
    ).resolves.toBeUndefined();
  });

  it('正好 3200 万像素可以，多一个像素不行，错误里写的是“万”', async () => {
    expect(MAX_SOURCE_PIXELS).toBe(32_000_000);
    await expect(checkSourceFile(file(pngHeader(8000, 4000)))).resolves.toBeUndefined();
    await expect(checkSourceFile(file(pngHeader(8000, 4001)))).rejects.toThrow(
      format(t.stampExtract.tooManyPixels, { n: 3200 }),
    );
    await expect(checkSourceFile(file(jpegHeader(6000, 6000)))).rejects.toThrow('3200');
  });

  it('不是 PNG/JPEG：说“不是图片”；空文件也是', async () => {
    await expect(checkSourceFile(file(new Uint8Array(200)))).rejects.toThrow(
      t.stampExtract.notImage,
    );
    await expect(checkSourceFile(file(new Uint8Array(0)))).rejects.toThrow(t.stampExtract.notImage);
    await expect(checkSourceFile(file(new TextEncoder().encode('GIF89a......')))).rejects.toThrow(
      t.stampExtract.notImage,
    );
  });

  it('文件太大：和导入、置入图片同一个上限，同一句话；不读内容', async () => {
    const big = file(pngHeader(10, 10));
    Object.defineProperty(big, 'size', { value: MAX_IMAGE_FILE_BYTES + 1 });
    const slice = vi.spyOn(big, 'slice');
    await expect(checkSourceFile(big)).rejects.toThrow(
      format(t.components.imageTooLarge, { n: MAX_IMAGE_FILE_BYTES / 1048576 }),
    );
    expect(slice).not.toHaveBeenCalled();
    const edge = file(pngHeader(10, 10));
    Object.defineProperty(edge, 'size', { value: MAX_IMAGE_FILE_BYTES });
    await expect(checkSourceFile(edge)).resolves.toBeUndefined();
  });

  it('读文件失败：说读不了', async () => {
    class FailingReader {
      onerror: (() => void) | null = null;
      onabort: (() => void) | null = null;
      onload: (() => void) | null = null;
      result: unknown = null;
      readAsArrayBuffer() {
        queueMicrotask(() => this.onerror?.());
      }
    }
    vi.stubGlobal('FileReader', FailingReader);
    try {
      await expect(checkSourceFile(file(pngHeader(10, 10)))).rejects.toThrow(
        t.components.imageReadFailed,
      );
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe('data URL 转 Blob', () => {
  it('Base64 的内容原样变成字节，类型取自 data URL；不走 fetch', async () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy);
    try {
      const blob = dataUrlToBlob('data:image/png;base64,iVBORw0KGgo=');
      expect(blob.type).toBe('image/png');
      expect(blob.size).toBe(8);
      expect(await bytesOf(blob)).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
      expect(dataUrlToBlob('data:;base64,AAAA').type).toBe('image/png');
      expect(dataUrlToBlob('data:image/jpeg;base64,').size).toBe(0);
      expect(fetchSpy).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('不是 Base64 的 data URL、Base64 坏了：说解不开', () => {
    expect(() => dataUrlToBlob('data:image/png,abc')).toThrow(t.stampExtract.decodeFailed);
    expect(() => dataUrlToBlob('image/png;base64,AAAA')).toThrow(t.stampExtract.decodeFailed);
    expect(() => dataUrlToBlob('data:image/png;base64,@@@@')).toThrow(t.stampExtract.decodeFailed);
    expect(() => dataUrlToBlob('')).toThrow(t.stampExtract.decodeFailed);
  });
});
