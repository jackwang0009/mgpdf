/**
 * 测试用：jsdom（和 Node）没有 `FontFace`、`document.fonts`，装一份假的，记着建了哪些、装进了哪些。
 */
import { vi } from 'vitest';

/** 一个假的 `FontFace`：记着名字、字节和粗细。 */
export interface FakeFace {
  readonly family: string;
  readonly source: unknown;
  readonly weight: string;
}

export interface FakeFontSet {
  /** 建过的 `FontFace`（装没装进去都算） */
  readonly made: FakeFace[];
  /** 装进 `document.fonts` 的 */
  readonly added: FakeFace[];
  /** 设成 true：之后建的字体加载失败（字节坏了） */
  broken: boolean;
  /** 拿掉假的（测试结束时调） */
  uninstall(): void;
}

export function installFakeFonts(): FakeFontSet {
  const set: FakeFontSet = {
    made: [],
    added: [],
    broken: false,
    uninstall: () => {
      vi.unstubAllGlobals();
      Reflect.deleteProperty(document, 'fonts');
    },
  };
  class Face implements FakeFace {
    readonly weight: string;
    constructor(
      readonly family: string,
      readonly source: unknown,
      descriptors: { weight?: string } = {},
    ) {
      this.weight = descriptors.weight ?? 'normal';
      set.made.push(this);
    }
    load(): Promise<Face> {
      return set.broken ? Promise.reject(new Error('字体数据不对')) : Promise.resolve(this);
    }
  }
  vi.stubGlobal('FontFace', Face);
  Object.defineProperty(document, 'fonts', {
    configurable: true,
    value: { add: (face: FakeFace) => set.added.push(face) },
  });
  return set;
}
