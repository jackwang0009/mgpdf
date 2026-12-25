# 内置中文字体

方案 5.4、12.1 和《开源许可与合规清单》2.4。字体文件**不入库**：`scripts/build-fonts.ps1` 按 `manifest.json`
下载原字体、裁字改名，做到本目录；打安装包时装到程序旁边的 `fonts\`。

| 文件 | 族名 | 取自 | 处理 | 大小 |
|---|---|---|---|---|
| `MagPDFHei-Regular.otf` | MagPDF 黑体 / MagPDF Hei | 思源黑体 CN Regular 2.005R | 裁字、改名 | 5.1 MB |
| `MagPDFHei-Bold.otf` | 同上，粗体 | 思源黑体 CN Bold 2.005R | 裁字、改名 | 5.1 MB |
| `MagPDFSong-Regular.otf` | MagPDF 宋体 / MagPDF Song | 思源宋体 CN Regular 2.003R | 裁字、改名 | 7.0 MB |
| `MagPDFSong-Bold.otf` | 同上，粗体 | 思源宋体 CN Bold 2.003R | 裁字、改名 | 7.2 MB |
| `MagPDFKai-Regular.ttf` | MagPDF 楷体 / MagPDF Kai | 霞鹜文楷 Regular v1.530 | 裁字、改名 | 12.9 MB |
| `ZhuqueFangsong-Regular.ttf` | 朱雀仿宋（预览测试版） | 朱雀仿宋 v0.212 | 原样，一个字节不改 | 8.8 MB |

四种来源都是 SIL OFL 1.1，许可全文（带各自的版权行）在 `licenses/`。下载地址、原字体和做出来的文件的大小与 SHA-256
都在 `manifest.json` 里。

## 做和核对

```powershell
pwsh scripts/build-fonts.ps1           # 做到 assets\fonts\（已经做好、和清单一致的不重做）
pwsh scripts/build-fonts.ps1 -Verify   # 只核对，不下载、不用 Python
```

Windows PowerShell 5.1 也能跑。需要 Python 3.10 以上，脚本在 `target\fonts-build\venv` 里装固定版本的 fontTools 和
Pillow，不动系统里的 Python。原字体下到 `target\fonts-build\download\`（约 150 MB，删了下次重下），下载走环境变量
`HTTPS_PROXY`。做的时候每个字体都会重新打开核对：字集里原字体有的字一个不少、抽 200 个字的轮廓和进距与原字体一样、
除版权行以外找不到保留字体名、粗细标记和行高对，最后对上清单里的大小和 SHA-256。`-SampleDir <目录>` 另外给每款画一张
样张，换版本后打开看一眼。

测试用现造的小字体，不需要下载原字体；用做字体时建好的虚拟环境，或任何装了 `scripts/fonts/requirements.txt` 里
那两个包的 Python：

```powershell
target\fonts-build\venv\Scripts\python.exe -I -X utf8 -m unittest discover -s scripts\fonts
```

## 收哪些字

合起来 22480 个码点（`scripts/fonts/font_charset.py`）：

- GBK 双字节区能对上 Unicode 的全部字符，汉字 21003 个；GBK 里原来对到私用区的 14 个部件收现在的正式码位。
- 《通用规范汉字表》8105 字（`tgh-2013.txt`，取自 Unicode 17.0 的 Unihan `kTGH`，许可见 `licenses/Unicode-3.0.txt`）。
- GB 2312 的符号区（A1–A9 区）。
- 拉丁字母 U+0020–007E、U+00A0–017F，常用标点、单位符号、全角形式。

原字体里本来没有的字，裁出来的也没有：

| 字体 | 缺 | 缺的是 |
|---|---|---|
| 黑体、宋体 | 104 个 | 98 个带附加符号的拉丁字母（U+0104–017F 里的一部分）和 6 个标点 |
| 楷体 | 8 个 | 软连字符等几个不常用的标点和竖排记号 |
| 朱雀仿宋 | 10460 个 | 汉字 9959 个（《通用规范汉字表》里的一个不缺），和 ①⑴⒈、罗马数字、制表线、部分数学符号 |

缺的字由引擎换别的字体（方案 5.4）。

## 怎么改的（五个裁过的字体）

- **字形**：只留上面的字集和排版要用到的字形，轮廓一点不改。去掉字形提示（hinting），不影响轮廓。
- **版面特性**：只留 `ccmp`（如“——”连成一根）、`locl`、`calt`（文楷里数字之间的冒号抬高）、`kern`、`mark`、`mkmk`。
  `liga` 只有拉丁字母的 ff、fi 连字，改字时一个字一个字形更好，不留；全角半角变换、变体一类要手动开的特性用不上。
- **竖排**：第一版不做竖排（方案 4.4、5.5），`vert`、`vrt2` 等特性和 `vhea`、`vmtx`、`VORG` 三个表去掉。
- **名字**：按 OFL，改过的版本不许用保留字体名（思源是 `Source`，文楷是 `霞鹜`、`霞鶩`、`落霞孤鹜`、`落霞孤鶩`、`LXGW`）。
  名字表的族名、样式、全名、PostScript 名、版本号、唯一标识和中文名全部换掉，版本号写明取自哪一版
  （如 `Version 2.005; MagPDF subset 1`）；版权行（nameID 0）原样留着；作者、厂商、许可这几项带过来，含保留名的
  去掉；许可和许可网址仍是 OFL。CFF 表里的字体名、全名、族名和 CID 字体 FDArray 里的名字一起换；CFF 版权说明后面
  的商标声明（“Source is a trademark of …”）含保留名，只留版权行。文楷的厂商标记 `LXGW` 换成 `NONE`。
- **不改的**：`fsType` 是 0；粗体的 `fsSelection`、`usWeightClass`、`macStyle`，行高（hhea 和 OS/2 的几项）都和原字体一样。

霞鹜文楷的 `OFL.txt` 里有一条附加许可：从源码重编、或只为网页字体裁字转格式时可以沿用保留名。我们是随桌面软件装的字体
文件，不在这个范围里，所以照样改名。

朱雀仿宋还是预览版，作者请大家在正式版之前不要传播改过的版本，所以原样带（它的 `fsType` 是 8，允许嵌进文档）。它没有
保留字体名。

## 改做法、换版本

- 输出每次逐字节一样：fontTools 版本固定（`scripts/fonts/requirements.txt`），时间戳沿用原字体的。
- 改了裁字做法或字集：把 `manifest.json` 的 `subsetRevision` 加一，跑 `build-fonts.ps1 -UpdateManifest` 重记大小和 SHA-256。
- 换原字体版本：先改 `manifest.json` 里这个来源的地址、大小、SHA-256、版本号、版权行和 `licenses/` 里的全文，再
  `-UpdateManifest`。保留字体名变了的话 `reservedNames` 一起改。
- 第三方许可声明（`scripts/generate-notices.mjs`）直接读 `manifest.json` 和 `licenses/`，不用另外登记。
