// @vitest-environment jsdom
// 内置字体的字样：按字体列表认出是哪个内置字体，向宿主要文件装进页面。
import { METHOD } from '@magpdf/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { installFakeFonts } from '../document/fontFaceFixtures';
import type { FakeFontSet } from '../document/fontFaceFixtures';
import { createEditorStore } from '../store/editorStore';
import { EngineSession } from './engineSession';
import { FAKE_FONTS_WITH_BUILTIN, FakeEngine } from './fakeEngine';

let fonts: FakeFontSet | null = null;

afterEach(() => {
  fonts?.uninstall();
  fonts = null;
  vi.restoreAllMocks();
});

async function attached(read?: (file: string) => Promise<ArrayBuffer>) {
  const engine = new FakeEngine();
  engine.fonts = FAKE_FONTS_WITH_BUILTIN;
  const info = engine.open('提单.pdf', [
    { pageId: 1, width: 300, height: 440, rotate: 0, cropBox: [0, 0, 300, 440], objects: [] },
  ]);
  const session = new EngineSession({
    transport: engine.transport,
    store: createEditorStore(),
    pickDocument: () => Promise.resolve(null),
    listDocuments: () => Promise.resolve([info]),
    ...(read ? { builtinFont: read } : {}),
  });
  await session.attach();
  return { engine, editor: session.documentEditor('engine-1')! };
}

const bytes = () => Promise.resolve(new ArrayBuffer(4));

describe('EngineSession：内置字体装进页面', () => {
  it('列表里的内置字体带着文件名（font.system）', async () => {
    const { editor } = await attached(bytes);
    const kai = (await editor.listFonts!()).find((font) => font.family === 'MagPDF 楷体');
    expect(kai?.builtin).toEqual({ regular: 'MagPDFKai-Regular.ttf' });
  });

  it('按族名、别名、PDF 里的名字认，装进页面，返回 CSS 里该写的族名和粗细', async () => {
    fonts = installFakeFonts();
    const read = vi.fn(bytes);
    const { engine, editor } = await attached(read);
    expect(await editor.useBuiltinFont!('MagPDF Kai', false)).toEqual({
      family: 'MagPDF 楷体',
      weight: 'normal',
    });
    expect(await editor.useBuiltinFont!('MagPDF 黑体', true)).toEqual({
      family: 'MagPDF 黑体',
      weight: 'bold',
    });
    expect(await editor.useBuiltinFont!('ABCDEF+MagPDFSong-Bold', false)).toEqual({
      family: 'MagPDF 宋体',
      weight: 'bold',
    });
    expect(read.mock.calls).toEqual([
      ['MagPDFKai-Regular.ttf'],
      ['MagPDFHei-Bold.otf'],
      ['MagPDFSong-Bold.otf'],
    ]);
    expect(fonts.added.map((face) => face.family)).toContain('MagPDF Kai');
    // 同一个文件只要一次，字体列表也只问一次
    expect(await editor.useBuiltinFont!('MagPDF 楷体', false)).not.toBeNull();
    expect(read).toHaveBeenCalledTimes(3);
    expect(engine.transport.sent(METHOD.FONT_SYSTEM)).toHaveLength(1);
  });

  it('系统字体、认不出的名字、自动：不要文件，返回 null', async () => {
    fonts = installFakeFonts();
    const read = vi.fn(bytes);
    const { editor } = await attached(read);
    for (const name of ['黑体', 'Arial', 'Foo-Regular', '']) {
      expect(await editor.useBuiltinFont!(name, false), name).toBeNull();
    }
    expect(read).not.toHaveBeenCalled();
    expect(fonts.made).toHaveLength(0);
  });

  it('装不上（文件没了）、读不到字体列表：返回 null，不拒绝', async () => {
    fonts = installFakeFonts();
    vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const { editor } = await attached(() => Promise.reject(new Error('没有找到内置字体')));
    expect(await editor.useBuiltinFont!('MagPDF 楷体', false)).toBeNull();

    const failing = await attached(bytes);
    failing.engine.fontSystemError = { code: 2005, message: '读不到系统字体' };
    expect(await failing.editor.useBuiltinFont!('MagPDF 楷体', false)).toBeNull();
  });

  it('宿主给不了字体文件（浏览器里看界面）：返回 null，不问字体列表', async () => {
    const { engine, editor } = await attached();
    expect(await editor.useBuiltinFont!('MagPDF 楷体', false)).toBeNull();
    expect(engine.transport.sent(METHOD.FONT_SYSTEM)).toHaveLength(0);
  });
});
