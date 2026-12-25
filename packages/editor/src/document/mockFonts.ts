import type { SystemFont } from '@magpdf/protocol';

/**
 * 模拟文档（浏览器里看界面、没有宿主）的系统字体：字体下拉要有东西可选。桌面版的列表来自引擎（`font.system`）。
 * 顺序和引擎一样：有汉字的系统字体、内置字体、别的系统字体。
 */
export const MOCK_FONTS: readonly SystemFont[] = [
  {
    family: '微软雅黑',
    aliases: ['Microsoft YaHei'],
    embeddable: true,
    cjk: true,
    bold: true,
    italic: false,
  },
  { family: '黑体', aliases: ['SimHei'], embeddable: true, cjk: true, bold: false, italic: false },
  { family: '宋体', aliases: ['SimSun'], embeddable: true, cjk: true, bold: false, italic: false },
  { family: '楷体', aliases: ['KaiTi'], embeddable: true, cjk: true, bold: false, italic: false },
  // 随程序带的字体（浏览器里没有字体文件，用后备字体显示）
  {
    family: 'MagPDF 黑体',
    aliases: ['MagPDF Hei'],
    embeddable: true,
    cjk: true,
    bold: true,
    italic: false,
    builtin: { regular: 'MagPDFHei-Regular.otf', bold: 'MagPDFHei-Bold.otf' },
  },
  {
    family: '朱雀仿宋（预览测试版）',
    aliases: ['Zhuque Fangsong (technical preview)'],
    embeddable: true,
    cjk: true,
    bold: false,
    italic: false,
    builtin: { regular: 'ZhuqueFangsong-Regular.ttf' },
  },
  { family: 'Arial', aliases: [], embeddable: true, cjk: false, bold: true, italic: true },
  {
    family: 'Times New Roman',
    aliases: [],
    embeddable: true,
    cjk: false,
    bold: true,
    italic: true,
  },
  { family: 'Courier New', aliases: [], embeddable: true, cjk: false, bold: true, italic: true },
];
