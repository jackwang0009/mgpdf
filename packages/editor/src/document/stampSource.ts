/**
 * 提取印章对话框里不碰浏览器图像接口的那部分：框（用图的比例表示）的移动和缩放，框换算成原图的像素范围、
 * 页面上的 pt 范围，页面截图的分辨率，图片文件的检查，data URL 转 Blob。拿到 `File`、`Blob` 以外的东西都不用，
 * 测试环境里能直接跑。
 */
import { MAX_IMAGE_FILE_BYTES, RENDER_REGION_MAX_PIXELS } from '@magpdf/protocol';
import type { Point, Rect } from '../geometry';
import { format, t } from '../i18n';
import { imageSizeOf } from './imageSize';

/** 图片的像素数上限（3200 万，约 8000 × 4000）：再大的图解码要占上百 MB，手机照片也到不了。 */
export const MAX_SOURCE_PIXELS = 32_000_000;
/** 取回来、拿去算的那块图，长边最多这么多像素；原图更大时缩小。 */
export const REGION_MAX_SIDE = 1600;
/** 页面上的一块默认按这个分辨率画；长边超过 {@link REGION_MAX_SIDE} 时调低，但不低于 {@link REGION_DPI_MIN}。 */
export const REGION_DPI = 400;
export const REGION_DPI_MIN = 72;
/** 左边选框的那张页面缩略图画进这么大的方框。 */
export const SOURCE_THUMBNAIL_SIZE = 1024;
/** 读文件头最多看多少字节（JPEG 的尺寸在前面几段标记之后）。 */
const HEADER_BYTES = 1 << 20;

/** 框：左上角和宽高，都用整张图的比例（0–1）表示，和显示出来多大没有关系。 */
export interface NormalBox {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/** 框最小占整张图的这么多（每个方向），再小的拖动当作没拖。 */
export const BOX_MIN = 0.02;

/** 缩放用的手柄：四个角、四条边（方位）。 */
export type BoxHandle = 'n' | 's' | 'e' | 'w' | 'ne' | 'nw' | 'se' | 'sw';

const clamp = (value: number, low: number, high: number): number =>
  Math.min(high, Math.max(low, value));

/** 把点限制在图里（0–1）。 */
export function clampPoint(point: Point): Point {
  return { x: clamp(point.x, 0, 1), y: clamp(point.y, 0, 1) };
}

/** 两个点拉出的框；点先限制在图里。 */
export function boxFromPoints(a: Point, b: Point): NormalBox {
  const p = clampPoint(a);
  const q = clampPoint(b);
  return {
    x: Math.min(p.x, q.x),
    y: Math.min(p.y, q.y),
    width: Math.abs(p.x - q.x),
    height: Math.abs(p.y - q.y),
  };
}

/** 框够不够大（每个方向都不小于 {@link BOX_MIN}）。 */
export function isUsableBox(box: NormalBox): boolean {
  return box.width >= BOX_MIN && box.height >= BOX_MIN;
}

/** 认出来的印章的框，四边各多留这么多（按长边的比例）：「提取印章」要框比章大一点。 */
const STAMP_MARGIN = 0.08;

/**
 * 从识别面板提取认出来的印章时先放好的框：包住 `points`（页面坐标，pt），四边各放宽一点，换成页面的比例。
 * 出了页面的部分去掉，太小的放大到 {@link BOX_MIN}。
 */
export function boxAround(
  points: readonly Point[],
  pageWidth: number,
  pageHeight: number,
): NormalBox {
  const xs = points.map((p) => p.x);
  const ys = points.map((p) => p.y);
  const [left, top] = [Math.min(...xs), Math.min(...ys)];
  const [right, bottom] = [Math.max(...xs), Math.max(...ys)];
  const margin = Math.max(right - left, bottom - top) * STAMP_MARGIN;
  const box = boxFromPoints(
    { x: (left - margin) / pageWidth, y: (top - margin) / pageHeight },
    { x: (right + margin) / pageWidth, y: (bottom + margin) / pageHeight },
  );
  if (isUsableBox(box)) return box;
  const width = Math.max(box.width, BOX_MIN);
  const height = Math.max(box.height, BOX_MIN);
  return { x: Math.min(box.x, 1 - width), y: Math.min(box.y, 1 - height), width, height };
}

/** 平移；大小不变，推到图边就停。 */
export function moveBox(box: NormalBox, dx: number, dy: number): NormalBox {
  return {
    ...box,
    x: clamp(box.x + dx, 0, 1 - box.width),
    y: clamp(box.y + dy, 0, 1 - box.height),
  };
}

/**
 * 拖一个手柄（`dx`、`dy` 是从按下去起手的移动量，都是图的比例）：手柄对着的边跟着动，另一侧不动。
 * 不会翻过去，窄到 {@link BOX_MIN} 就停；也不会出图。
 */
export function resizeBox(box: NormalBox, handle: BoxHandle, dx: number, dy: number): NormalBox {
  let left = box.x;
  let top = box.y;
  let right = box.x + box.width;
  let bottom = box.y + box.height;
  if (handle.includes('w')) left = clamp(left + dx, 0, right - BOX_MIN);
  if (handle.includes('e')) right = clamp(right + dx, left + BOX_MIN, 1);
  if (handle.includes('n')) top = clamp(top + dy, 0, bottom - BOX_MIN);
  if (handle.includes('s')) bottom = clamp(bottom + dy, top + BOX_MIN, 1);
  return { x: left, y: top, width: right - left, height: bottom - top };
}

/** 在图的正中间、占短边多少比例（0–1）的一个方框：用键盘开始选的时候用。 */
export function centeredBox(share: number, aspect: number): NormalBox {
  // aspect 是图的宽 / 高：比例相同时，方框在像素上是正方形
  const width = aspect >= 1 ? share / aspect : share;
  const height = aspect >= 1 ? share : share * aspect;
  return { x: (1 - width) / 2, y: (1 - height) / 2, width, height };
}

/** 框在原图上的像素范围：取整，至少 1×1，不出图。 */
export function boxPixelRect(
  box: NormalBox,
  imageWidth: number,
  imageHeight: number,
): { x: number; y: number; width: number; height: number } {
  const x0 = clamp(Math.round(box.x * imageWidth), 0, Math.max(0, imageWidth - 1));
  const y0 = clamp(Math.round(box.y * imageHeight), 0, Math.max(0, imageHeight - 1));
  const x1 = clamp(Math.round((box.x + box.width) * imageWidth), x0 + 1, imageWidth);
  const y1 = clamp(Math.round((box.y + box.height) * imageHeight), y0 + 1, imageHeight);
  return { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
}

/** 框在页面上的范围（页面坐标，pt）：页面的显示宽高乘上比例。 */
export function boxPageRect(box: NormalBox, pageWidth: number, pageHeight: number): Rect {
  return {
    x: box.x * pageWidth,
    y: box.y * pageHeight,
    width: box.width * pageWidth,
    height: box.height * pageHeight,
  };
}

/**
 * 页面上这一块（pt）的截图分辨率：默认 {@link REGION_DPI}；这样画出来长边超过 {@link REGION_MAX_SIDE} 像素时，
 * 调低到不超过 {@link REGION_MAX_SIDE}，但不低于 {@link REGION_DPI_MIN}。总是整数：`render.region` 的 `dpi`
 * 是整数，带小数的引擎当参数不合法拒绝。
 */
export function regionDpi(rect: Rect): number {
  const longSide = Math.max(rect.width, rect.height);
  if (!(longSide > 0)) return REGION_DPI;
  const fitting = (REGION_MAX_SIDE * 72) / longSide;
  // 往下取整，长边才不会超过上限；正好是整数的（800 pt 对 144 dpi）不能被浮点误差带到下一个整数去
  return Math.floor(Math.max(REGION_DPI_MIN, Math.min(REGION_DPI, fitting)) + 1e-6);
}

/** 这一块按这个分辨率画出来，像素数超过引擎一次肯画的上限（很大的页面上框了一大块）。 */
export function isRegionTooLarge(rect: Rect, dpi: number): boolean {
  const width = Math.round((rect.width * dpi) / 72);
  const height = Math.round((rect.height * dpi) / 72);
  return width * height > RENDER_REGION_MAX_PIXELS;
}

/** 去掉文件名最后的扩展名；没有扩展名（或者点在开头）时原样返回。 */
export function stripExtension(fileName: string): string {
  const dot = fileName.lastIndexOf('.');
  return dot > 0 ? fileName.slice(0, dot) : fileName;
}

/** 读出 Blob 的字节。读不出来时抛“无法读取所选图片”。 */
function readBytes(blob: Blob): Promise<Uint8Array> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    const failed = () => reject(new Error(t.components.imageReadFailed));
    reader.onerror = failed;
    reader.onabort = failed;
    reader.onload = () => {
      if (reader.result instanceof ArrayBuffer) resolve(new Uint8Array(reader.result));
      else failed();
    };
    reader.readAsArrayBuffer(blob);
  });
}

/**
 * 检查选的文件能不能拿来提取：不超过单张图片的大小限制（和导入、置入图片一样），是 PNG 或 JPEG
 * （只看文件头，不解码），像素数不超过 {@link MAX_SOURCE_PIXELS}。不行时抛错，`message` 就是给用户看的话。
 */
export async function checkSourceFile(file: Blob): Promise<void> {
  if (file.size > MAX_IMAGE_FILE_BYTES) {
    throw new Error(
      format(t.components.imageTooLarge, { n: MAX_IMAGE_FILE_BYTES / (1024 * 1024) }),
    );
  }
  const size = imageSizeOf(await readBytes(file.slice(0, HEADER_BYTES)));
  if (!size) throw new Error(t.stampExtract.notImage);
  if (size.width * size.height > MAX_SOURCE_PIXELS) {
    throw new Error(format(t.stampExtract.tooManyPixels, { n: MAX_SOURCE_PIXELS / 10_000 }));
  }
}

/**
 * data URL（Base64）转成 Blob，自己拆开转，不用 `fetch('data:…')`：桌面应用的内容安全策略里
 * `connect-src` 不含 `data:`。
 */
export function dataUrlToBlob(dataUrl: string): Blob {
  const comma = dataUrl.indexOf(',');
  const head = /^data:([^;,]*);base64$/.exec(comma < 0 ? '' : dataUrl.slice(0, comma));
  if (!head) throw new Error(t.stampExtract.decodeFailed);
  let text: string;
  try {
    text = atob(dataUrl.slice(comma + 1));
  } catch {
    throw new Error(t.stampExtract.decodeFailed);
  }
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
  return new Blob([bytes], { type: head[1] || 'image/png' });
}
