/**
 * 测试用的识别结果：横着的一行、每个字等宽的 `chars`、“每行一段”的版面（识别库分析不出版面时给的样子）。
 */
import type { OcrBlock, OcrLine, OcrPageDone, OcrQuad } from './ocr';

/** 轴对齐的四点框。 */
export function box(x: number, y: number, width: number, height: number): OcrQuad {
  return [
    { x, y },
    { x: x + width, y },
    { x: x + width, y: y + height },
    { x, y: y + height },
  ];
}

/** 每个字占一样宽的位置：第 i 个字从 i/n 到 (i+1)/n。 */
export function evenChars(text: string): [number, number][] {
  const n = Array.from(text).length;
  return Array.from({ length: n }, (_, i) => [i / n, (i + 1) / n]);
}

/** 一行字：默认从 (10, 10) 起、每个字 10 pt 宽、高 14 pt，每个字的位置定得出来。 */
export function ocrLine(text: string, more: Partial<OcrLine> & { x?: number; y?: number } = {}) {
  const { x = 10, y = 10, ...rest } = more;
  const line: OcrLine = {
    text,
    quad: box(x, y, Array.from(text).length * 10, 14),
    confidence: 0.95,
    lowConfidence: false,
    chars: evenChars(text),
    lowChars: [],
    ...rest,
  };
  return line;
}

/** 每行一段。 */
export function plainBlocks(lines: readonly OcrLine[]): OcrBlock[] {
  return lines.map((line, index) => ({
    kind: 'paragraph',
    lines: [index],
    text: line.text.trim(),
  }));
}

/** 一页识别完的结果；没给版面就是每行一段。 */
export function ocrDone(
  lines: readonly OcrLine[],
  more: Partial<Omit<OcrPageDone, 'status' | 'lines'>> = {},
): OcrPageDone {
  return {
    status: 'done',
    language: 'mixed',
    lines,
    blocks: plainBlocks(lines),
    stamps: [],
    elapsedMs: 1,
    stale: false,
    ...more,
  };
}
