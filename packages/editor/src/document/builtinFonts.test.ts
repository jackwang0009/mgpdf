// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FAKE_FONTS_WITH_BUILTIN } from '../engine/fakeEngine';
import { BuiltinFontLoader, builtinFaceFor } from './builtinFonts';
import type { BuiltinFace } from './builtinFonts';
import { installFakeFonts } from './fontFaceFixtures';
import type { FakeFontSet } from './fontFaceFixtures';

const find = (name: string, bold = false) => builtinFaceFor(name, bold, FAKE_FONTS_WITH_BUILTIN);

describe('按名字认内置字体和要装的文件', () => {
  it('族名、别名都认，不分大小写；名字里带上族名和各别名', () => {
    expect(find('MagPDF 黑体')).toEqual({
      family: 'MagPDF 黑体',
      weight: 'normal',
      file: 'MagPDFHei-Regular.otf',
      names: ['MagPDF 黑体', 'MagPDF Hei'],
    });
    expect(find('magpdf hei')?.family).toBe('MagPDF 黑体');
    expect(find('朱雀仿宋（预览测试版）')?.file).toBe('ZhuqueFangsong-Regular.ttf');
    expect(find('Zhuque Fangsong (technical preview)')?.file).toBe('ZhuqueFangsong-Regular.ttf');
  });

  it('要粗体：有粗体文件的用粗体文件；没有的用常规体（浏览器自己加粗）', () => {
    expect(find('MagPDF 黑体', true)).toMatchObject({
      file: 'MagPDFHei-Bold.otf',
      weight: 'bold',
    });
    expect(find('MagPDF Song', true)).toMatchObject({
      file: 'MagPDFSong-Bold.otf',
      weight: 'bold',
    });
    expect(find('MagPDF 楷体', true)).toMatchObject({
      file: 'MagPDFKai-Regular.ttf',
      weight: 'normal',
    });
  });

  it('原有文字在 PDF 里的名字：带子集前缀、带样式后缀的，按 PDF 名字里的粗体挑文件', () => {
    expect(find('ABCDEF+MagPDFHei-Regular')).toMatchObject({
      family: 'MagPDF 黑体',
      file: 'MagPDFHei-Regular.otf',
      weight: 'normal',
    });
    expect(find('ABCDEF+MagPDFHei-Bold')).toMatchObject({
      file: 'MagPDFHei-Bold.otf',
      weight: 'bold',
    });
    expect(find('MagPDFKai-Regular')?.file).toBe('MagPDFKai-Regular.ttf');
    expect(find('MagPDF Song,Bold')).toMatchObject({ file: 'MagPDFSong-Bold.otf' });
  });

  it('朱雀仿宋：PDF 里写的是 PostScript 名（和文件名一样），和族名、别名都对不上，按文件名认', () => {
    expect(find('ZhuqueFangsong-Regular')).toMatchObject({
      family: '朱雀仿宋（预览测试版）',
      file: 'ZhuqueFangsong-Regular.ttf',
    });
    expect(find('XYZABC+ZhuqueFangsong-Regular')?.family).toBe('朱雀仿宋（预览测试版）');
  });

  it('系统字体、认不出的名字、空名字、自动：不是内置字体', () => {
    for (const name of ['黑体', 'SimHei', 'Arial', 'ABCDEF+Arial-BoldMT', 'Foo-Regular', '', ' ']) {
      expect(find(name), name).toBeNull();
    }
  });
});

describe('BuiltinFontLoader：把内置字体装进页面', () => {
  let fonts: FakeFontSet | null = null;
  afterEach(() => {
    fonts?.uninstall();
    fonts = null;
    vi.restoreAllMocks();
  });

  const bytes = new ArrayBuffer(8);
  const face = (name: string, bold = false): BuiltinFace => find(name, bold)!;

  it('向宿主要文件；每个名字建一份 FontFace（粗细写对），装进 document.fonts', async () => {
    fonts = installFakeFonts();
    const read = vi.fn(() => Promise.resolve(bytes));
    const loader = new BuiltinFontLoader(read);
    expect(await loader.load(face('MagPDF 黑体', true))).toBe(true);
    expect(read).toHaveBeenCalledWith('MagPDFHei-Bold.otf');
    expect(fonts.added.map(({ family, weight }) => [family, weight])).toEqual([
      ['MagPDF 黑体', 'bold'],
      ['MagPDF Hei', 'bold'],
    ]);
    expect(fonts.added.every((added) => added.source === bytes)).toBe(true);
  });

  it('一个文件只要一次（同时要、装好以后再要都一样）；常规体和粗体各要各的', async () => {
    fonts = installFakeFonts();
    const read = vi.fn(() => Promise.resolve(bytes));
    const loader = new BuiltinFontLoader(read);
    await Promise.all([loader.load(face('MagPDF 黑体')), loader.load(face('MagPDF Hei'))]);
    await loader.load(face('MagPDF 黑体'));
    expect(read.mock.calls).toEqual([['MagPDFHei-Regular.otf']]);
    await loader.load(face('MagPDF 黑体', true));
    await loader.load(face('ABCDEF+MagPDFHei-Bold'));
    expect(read.mock.calls).toEqual([['MagPDFHei-Regular.otf'], ['MagPDFHei-Bold.otf']]);
    expect(fonts.added).toHaveLength(4);
  });

  it('拿不到（文件没了）、字节坏了：返回 false，不抛；记着，不再反复要', async () => {
    fonts = installFakeFonts();
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const read = vi.fn(() => Promise.reject(new Error('没有找到内置字体')));
    const loader = new BuiltinFontLoader(read);
    expect(await loader.load(face('MagPDF 楷体'))).toBe(false);
    expect(await loader.load(face('MagPDF 楷体'))).toBe(false);
    expect(read).toHaveBeenCalledTimes(1);
    expect(warn).toHaveBeenCalledTimes(1);

    fonts.broken = true;
    const broken = new BuiltinFontLoader(() => Promise.resolve(bytes));
    expect(await broken.load(face('MagPDF 宋体'))).toBe(false);
    expect(fonts.added).toHaveLength(0);
  });

  it('没有 FontFace 的环境（jsdom）：返回 false，不向宿主要文件', async () => {
    const read = vi.fn(() => Promise.resolve(bytes));
    expect(await new BuiltinFontLoader(read).load(face('MagPDF 楷体'))).toBe(false);
    expect(read).not.toHaveBeenCalled();
  });
});
