/**
 * 安装包端到端测试：把安装包真的装一遍，用一遍，覆盖装一遍，再卸载，看卸载以后干净不干净。
 *
 * ！！这个脚本会真的运行安装程序和卸载程序，真的写、改、删当前用户的注册表、开始菜单、两个数据目录里的文件。
 * 没带 --really-install 时只打印会动哪些地方，然后退出（退出码 2），什么都不动。
 * 要在干净的 Windows 账户或虚拟机里跑，不要在有真实数据的账户里跑。下面任何一项成立，脚本都拒绝开始：
 *   - 已经装了 MagPDF（卸载列表、HKCU\Software\MagPDF、应用登记、ProgID、.pdf“打开方式”里的 MagPDF.PDF、开始菜单和桌面的快捷方式；
 *     HKLM 下以前的安装也算）；
 *   - 有 magpdf-desktop.exe 或 magpdf-engine.exe 在运行；
 *   - %LOCALAPPDATA%\MagPDF 或 %APPDATA%\MagPDF 已经存在（里面可能有真实的模板和设置；测试要往里放一个“别人的文件”，
 *     测完删掉，所以这两个目录必须本来就不存在）；
 *   - 本机没装 WebView2 运行库（不然安装包会联网下载、安装系统组件）。
 *
 * 做什么（装到临时目录，路径里故意带空格和中文）：
 *   1. 事先放“别人的文件”：安装目录里三处（根目录、models\ 里、另一个子目录里），两个数据目录里各一个；卸载后必须都还在。
 *      注册表这几棵树的内容事先记成快照：HKCU\Software\MagPDF、卸载列表里的 MagPDF、Classes 下的应用登记、MagPDF.PDF、.pdf，
 *      Explorer\FileExts\.pdf（默认程序），Run（自启动）。
 *   2. 静默安装（/S /D=）→ 核对：文件和暂存目录里的逐个一样（大小、SHA-256），只多一个 uninstall.exe；卸载列表、安装位置、
 *      “打开方式”登记、开始菜单快捷方式（指向装好的程序）；没有桌面快捷方式；.pdf 的默认程序、Run 没变。
 *   3. 用装好的程序打开一份 PDF（数据目录指到临时目录，不碰真实的）：引擎载入的 pdfium.dll 是安装目录里的；
 *      再把装好的程序交给 ocr.mjs 跑一遍识别（装好的模型和 ONNX Runtime 能用）。
 *   4. 程序开着时：再装、卸载都被拒绝（静默模式退出码 2），文件原样不动。
 *   5. 关掉程序，覆盖安装一次：文件、注册表和第一次装完时一模一样。给了 --old-installer 时，先装旧版本、再覆盖成新版本，
 *      旧版本多出来的文件被清掉。
 *   6. 静默卸载：文件、注册表、开始菜单快捷方式恢复成测试前的样子（逐项比对事先记下的快照），“别人的文件”都还在，
 *      两个数据目录里的文件没动（静默卸载永远不删数据）。
 *   7. 清理：删掉“别人的文件”和临时目录。中途失败也先把装进去的卸载干净，再报错。
 * “卸载界面里勾了‘同时删除我的模板和设置’才删数据”要在界面里手工试，这个脚本只验静默卸载不删数据。
 *
 * 用法：
 *   node apps/desktop/e2e/installer.mjs --really-install [--installer <安装包>] [--staging <暂存目录>]
 *                                       [--old-installer <旧版本的安装包>] [--skip-ocr]
 *   --installer      默认是 target/installer/ 下唯一的 MagPDF-*-setup.exe（先运行 scripts/build-installer.ps1）
 *   --staging        默认 target/installer/staging，装好的文件要和里面的一样
 *   --old-installer  旧版本的安装包，用来试“覆盖安装把旧版本多出来的文件清掉”
 *   --skip-ocr       不跑第 3 步里的识别流程（ocr.mjs，要一两分钟）
 *
 * 结果打印成一行 JSON。
 */
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  cleanUp,
  connect,
  enginePid,
  isRunning,
  launchApp,
  repo,
  requestWindowClose,
  sleep,
  tilesSettled,
  waitFor,
} from './harness.mjs';

const MAIN_EXE = 'magpdf-desktop.exe';
const ENGINE_EXE = 'magpdf-engine.exe';
const UNINSTALLER = 'uninstall.exe';
const FOREIGN_NAME = '别人的文件.txt';
/** 被测程序是“MagPDF”，注册表和快捷方式的名字都从这里来。 */
const PRODUCT = 'MagPDF';
const WEBVIEW2_GUID = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

/** 安装、卸载会动的 HKCU 注册表树（PowerShell 的路径写法）。 */
const REG = {
  uninstall: 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MagPDF',
  product: 'HKCU:\\Software\\MagPDF',
  app: 'HKCU:\\Software\\Classes\\Applications\\magpdf-desktop.exe',
  progId: 'HKCU:\\Software\\Classes\\MagPDF.PDF',
  pdf: 'HKCU:\\Software\\Classes\\.pdf',
  // 下面两项安装程序不该动：默认程序（UserChoice 在这棵树里）和自启动
  fileExts: 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.pdf',
  run: 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run',
};
const SNAPSHOT_KEYS = Object.values(REG);
/** 以前按“所有用户”装的话会留在 HKLM 下；有就拒绝开始（只读检查）。 */
const MACHINE_TRACES = [
  'HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MagPDF',
  'HKLM:\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MagPDF',
  'HKLM:\\Software\\MagPDF',
];
const WEBVIEW2_KEYS = [
  `HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\${WEBVIEW2_GUID}`,
  `HKLM:\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${WEBVIEW2_GUID}`,
  `HKCU:\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${WEBVIEW2_GUID}`,
];

const here = dirname(fileURLToPath(import.meta.url));

/** 不做任何事就退出：参数不对、条件不满足。退出码 2 和“测试没通过”（1）分开。 */
function refuse(message) {
  console.error(message);
  process.exit(2);
}

if (process.platform !== 'win32') refuse('安装包测试只能在 Windows 上跑。');

const options = {
  reallyInstall: false,
  installer: null,
  staging: join(repo, 'target', 'installer', 'staging'),
  oldInstaller: null,
  skipOcr: false,
};
{
  const argv = process.argv.slice(2);
  for (let at = 0; at < argv.length; at++) {
    const arg = argv[at];
    const pathValue = () => {
      const next = argv[++at];
      if (!next || next.startsWith('--')) refuse(`${arg} 后面要跟一个路径。`);
      return resolve(next);
    };
    if (arg === '--really-install') options.reallyInstall = true;
    else if (arg === '--installer') options.installer = pathValue();
    else if (arg === '--staging') options.staging = pathValue();
    else if (arg === '--old-installer') options.oldInstaller = pathValue();
    else if (arg === '--skip-ocr') options.skipOcr = true;
    else refuse(`不认识的参数 ${arg}（看这个文件开头的用法）。`);
  }
}

// --- PowerShell 和注册表的辅助 -------------------------------------------------------------------------------

/** PowerShell 的单引号字符串：里面的单引号写成两个。 */
const q = (text) => `'${String(text).replaceAll("'", "''")}'`;

/** 运行一段 PowerShell，返回标准输出（去掉首尾空白，换行统一成 \n）。脚本用 -EncodedCommand 传，不受引号规则影响。 */
function powershell(script) {
  const full = `$ErrorActionPreference = 'Stop'\n[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)\n${script}`;
  const out = execFileSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-NonInteractive',
      '-ExecutionPolicy',
      'Bypass',
      '-EncodedCommand',
      Buffer.from(full, 'utf16le').toString('base64'),
    ],
    { encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 },
  );
  return out
    .replace(/^\uFEFF/, '')
    .replace(/\r\n/g, '\n')
    .trim();
}

/** 把几棵注册表树整个读出来：{ 路径: null（没有这个键）或 { values: [{ name, kind, value }], keys: [{ name, node }] } }。 */
function dumpRegistry(paths) {
  const script = `
function Dump([string]$path) {
  if (-not (Test-Path -LiteralPath $path)) { return $null }
  $key = Get-Item -LiteralPath $path
  $values = @()
  foreach ($name in $key.GetValueNames()) {
    $value = $key.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
    if ($value -is [byte[]]) { $value = [Convert]::ToBase64String($value) }
    $values += [pscustomobject]@{ name = $name; kind = $key.GetValueKind($name).ToString(); value = $value }
  }
  $keys = @()
  foreach ($child in @(Get-ChildItem -LiteralPath $path)) {
    $keys += [pscustomobject]@{ name = $child.PSChildName; node = (Dump $child.PSPath) }
  }
  return [pscustomobject]@{ values = $values; keys = $keys }
}
$result = [ordered]@{}
foreach ($path in @(${paths.map(q).join(', ')})) { $result[$path] = Dump $path }
ConvertTo-Json -Depth 40 -Compress -InputObject $result`;
  return JSON.parse(powershell(script));
}

const byName = (a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0);

/** 值和子键按名字排好序，比较快照时不受枚举顺序影响。 */
function normalize(node) {
  if (!node) return null;
  return {
    values: [...node.values].sort(byName),
    keys: node.keys.map((key) => ({ name: key.name, node: normalize(key.node) })).sort(byName),
  };
}

function normalizeAll(snapshot) {
  return Object.fromEntries(
    Object.entries(snapshot).map(([path, node]) => [path, normalize(node)]),
  );
}

/** 从读出来的树里取子键（名字不分大小写）；没有就是 null。 */
function subkey(node, ...names) {
  let at = node;
  for (const name of names) {
    at = at?.keys.find((key) => key.name.toLowerCase() === name.toLowerCase())?.node ?? null;
  }
  return at;
}

/** 取值（名字不分大小写，默认值的名字是空串）；没有就是 undefined。 */
function regValue(node, name = '') {
  return node?.values.find((entry) => entry.name.toLowerCase() === name.toLowerCase())?.value;
}

// --- 路径、守卫和计划 -----------------------------------------------------------------------------------------

const folders = JSON.parse(
  powershell(
    `ConvertTo-Json -Compress -InputObject ([ordered]@{ programs = [Environment]::GetFolderPath('Programs'); desktop = [Environment]::GetFolderPath('Desktop'); appData = [Environment]::GetFolderPath('ApplicationData'); localAppData = [Environment]::GetFolderPath('LocalApplicationData') })`,
  ),
);
/** 安装程序和卸载程序认的两个数据目录（写死在程序和安装脚本里，改不了位置）。 */
const dataDirs = [join(folders.localAppData, PRODUCT), join(folders.appData, PRODUCT)];
const startMenuLink = join(folders.programs, `${PRODUCT}.lnk`);
const desktopLink = join(folders.desktop, `${PRODUCT}.lnk`);
const samplePdf = join(repo, 'tests', 'corpus', 'synthetic', 'freight-bl-composite.pdf');

function findInstaller() {
  if (options.installer) return options.installer;
  const dir = join(repo, 'target', 'installer');
  const found = existsSync(dir)
    ? readdirSync(dir).filter((name) => /^MagPDF-.+-setup\.exe$/i.test(name))
    : [];
  if (found.length !== 1) {
    refuse(
      `在 ${dir} 里要正好有一个 MagPDF-*-setup.exe（现在有 ${found.length} 个）。` +
        '先运行 scripts/build-installer.ps1，或者用 --installer 指定。',
    );
  }
  return join(dir, found[0]);
}
const installer = findInstaller();
/** 安装包文件名里的版本号（MagPDF-0.1.0-setup.exe → 0.1.0）；文件名不是这个格式就不核对版本。 */
const installerVersion = /^MagPDF-(.+)-setup\.exe$/i.exec(basename(installer))?.[1] ?? null;

function printPlan() {
  const lines = [
    '这个脚本会真的运行安装程序和卸载程序。没带 --really-install，所以什么都没动。带上它会动下面这些地方：',
    '',
    '会运行：',
    `  ${installer} /S /D=<临时安装目录>`,
    ...(options.oldInstaller
      ? [`  ${options.oldInstaller} /S /D=<临时安装目录>（旧版本，先装它再覆盖）`]
      : []),
    `  <临时安装目录>\\${UNINSTALLER} /S`,
    `  <临时安装目录>\\${MAIN_EXE}（数据目录指到临时目录，不碰真实的）`,
    '',
    '会写、改、删：',
    `  临时安装目录  ${join(tmpdir(), 'magpdf-installer-e2e-xxxx', '安装 目录', PRODUCT)}（测完删）`,
    '  注册表（当前用户）：',
    `    ${REG.uninstall}（卸载列表）`,
    `    ${REG.product}\\${PRODUCT}（安装位置）`,
    `    ${REG.app}（“打开方式”的应用登记）`,
    `    ${REG.progId}（自己的 ProgID）`,
    `    ${REG.pdf}\\OpenWithProgids 里的 MagPDF.PDF（.pdf 的“打开方式”列表）`,
    `  开始菜单  ${startMenuLink}`,
    `  数据目录  ${dataDirs[0]}`,
    `            ${dataDirs[1]}`,
    '            （先建目录，各放一个“别人的文件”，测完删；这两个目录已经存在就拒绝开始）',
    '',
    '只读：',
    `  ${REG.fileExts}、${REG.run}（核对没被改）；HKLM 下以前的安装痕迹；WebView2 的注册表项；运行中的进程。`,
    '',
    '建议在干净的 Windows 账户或虚拟机里跑。要真跑，加上 --really-install。',
  ];
  console.log(lines.join('\n'));
}

/** 现在这台机器上有没有装过 MagPDF 的痕迹：返回人能读的清单（只读）。 */
function installTraces() {
  const openWith = `${REG.pdf}\\OpenWithProgids`;
  return JSON.parse(
    powershell(`
$hits = @()
foreach ($path in @(${[REG.uninstall, REG.product, REG.app, REG.progId, ...MACHINE_TRACES].map(q).join(', ')})) {
  if (Test-Path -LiteralPath $path) { $hits += $path }
}
$key = Get-Item -LiteralPath ${q(openWith)} -ErrorAction SilentlyContinue
if ($key -and $null -ne $key.GetValue('MagPDF.PDF', $null)) { $hits += ${q(`${openWith} 里的 MagPDF.PDF`)} }
foreach ($path in @(${[startMenuLink, desktopLink].map(q).join(', ')})) {
  if (Test-Path -LiteralPath $path) { $hits += $path }
}
ConvertTo-Json -Compress -InputObject @($hits)`),
  );
}

function runningProcesses() {
  const out = powershell(
    "Get-Process -Name 'magpdf-desktop', 'magpdf-engine' -ErrorAction SilentlyContinue | ForEach-Object { '' + $_.Id + ' ' + $_.ProcessName }",
  );
  return out ? out.split('\n') : [];
}

function webview2Installed() {
  const out = powershell(`
$found = $false
foreach ($path in @(${WEBVIEW2_KEYS.map(q).join(', ')})) {
  $key = Get-Item -LiteralPath $path -ErrorAction SilentlyContinue
  if ($key -and $key.GetValue('pv', '')) { $found = $true }
}
$found`);
  return out === 'True';
}

/** 开始之前的所有只读检查；任何一项不满足就什么都不动地退出。 */
function checkPreconditions() {
  const problems = [];
  if (!existsSync(installer)) problems.push(`找不到安装包 ${installer}`);
  if (options.oldInstaller && !existsSync(options.oldInstaller)) {
    problems.push(`找不到旧版本的安装包 ${options.oldInstaller}`);
  }
  if (!existsSync(join(options.staging, MAIN_EXE))) {
    problems.push(`暂存目录 ${options.staging} 里没有 ${MAIN_EXE}`);
  }
  if (!existsSync(samplePdf)) problems.push(`找不到样本 ${samplePdf}`);
  for (const trace of installTraces()) problems.push(`已经装过 MagPDF：${trace}`);
  for (const running of runningProcesses()) problems.push(`程序在运行：${running}`);
  for (const dir of dataDirs) {
    if (existsSync(dir)) problems.push(`数据目录已经存在，里面可能有真实数据：${dir}`);
  }
  if (!webview2Installed()) problems.push('本机没装 WebView2 运行库（安装包会联网下载安装它）');
  if (problems.length > 0) {
    refuse(['不满足开始的条件，什么都没动：', ...problems.map((text) => `  - ${text}`)].join('\n'));
  }
}

if (!options.reallyInstall) {
  printPlan();
  process.exit(2);
}
checkPreconditions();

// --- 核对：文件、注册表、快捷方式 -------------------------------------------------------------------------------

/** 事先放在安装目录里的“别人的文件”（相对路径，用 /）：根目录里、安装程序自己也会建的 models\ 里、别的子目录里。 */
const FOREIGN_IN_INSTALL = [FOREIGN_NAME, 'models/别人的模型.onnx', '别人的目录/x.txt'];

/** 目录里所有的文件：Map（相对路径，小写，用 /  →  { path, size, sha256 }）。 */
function listFiles(root) {
  const files = new Map();
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile()) {
        const bytes = readFileSync(full);
        files.set(relative(root, full).replaceAll('\\', '/').toLowerCase(), {
          path: full,
          size: bytes.length,
          sha256: createHash('sha256').update(bytes).digest('hex'),
        });
      }
    }
  };
  walk(root);
  return files;
}

/** 文件表缩成 { 相对路径: SHA-256 }，用来比“前后一样”。 */
const fingerprint = (files) =>
  Object.fromEntries([...files].map(([name, file]) => [name, file.sha256]));

/** 路径、注册表里的字符串不分大小写地比。 */
function sameText(actual, expected, what) {
  assert.equal(String(actual).toLowerCase(), String(expected).toLowerCase(), what);
}

/**
 * 装完以后安装目录里的东西：暂存目录里的文件逐个都在而且内容一样，只多一个 uninstall.exe 和事先放的“别人的文件”，
 * 别人的文件还在；`goneNames` 里的（旧版本才有的）文件已经没了。返回文件个数。
 */
function checkInstalledFiles(label, installDir, staged, goneNames = []) {
  const installed = listFiles(installDir);
  const problems = [];
  for (const [name, want] of staged) {
    const got = installed.get(name);
    if (!got) problems.push(`缺少 ${name}`);
    else if (got.size !== want.size || got.sha256 !== want.sha256) {
      problems.push(`${name} 和暂存目录里的不一样`);
    }
  }
  for (const name of installed.keys()) {
    if (staged.has(name) || name === UNINSTALLER || FOREIGN_IN_INSTALL.includes(name)) continue;
    problems.push(`多出来的文件 ${name}`);
  }
  if (!installed.has(UNINSTALLER)) problems.push(`没有 ${UNINSTALLER}`);
  for (const name of FOREIGN_IN_INSTALL) {
    if (!installed.has(name)) problems.push(`别人的文件不见了 ${name}`);
  }
  for (const name of goneNames) {
    if (installed.has(name)) problems.push(`旧版本才有的文件还在 ${name}`);
  }
  assert.deepEqual(problems, [], `${label}：安装目录里的文件不对`);
  return installed.size;
}

/** 卸载以后：装的文件都没了，只剩“别人的文件”；我们建的空子目录也没了，别人的文件所在的 models\ 留着。 */
function checkUninstalledFiles(installDir) {
  const left = [...listFiles(installDir).keys()].sort();
  assert.deepEqual(left, [...FOREIGN_IN_INSTALL].sort(), '卸载后安装目录里应该只剩“别人的文件”');
  for (const name of ['models/ocr', 'models/onnxruntime', 'fonts/licenses', 'fonts']) {
    assert.ok(!existsSync(join(installDir, ...name.split('/'))), `卸载后空目录 ${name} 还在`);
  }
  assert.ok(existsSync(join(installDir, 'models')), '有别人的文件的 models 目录不该被删');
}

/** 装完以后注册表里要有的东西，逐项核对值。 */
function checkInstalledRegistry(snapshot, installDir) {
  const exe = join(installDir, MAIN_EXE);
  const command = `"${exe}" "%1"`;

  const uninstall = snapshot[REG.uninstall];
  assert.ok(uninstall, '卸载列表里没有 MagPDF');
  sameText(regValue(uninstall, 'DisplayName'), PRODUCT, '卸载列表：DisplayName');
  sameText(regValue(uninstall, 'Publisher'), PRODUCT, '卸载列表：Publisher');
  if (installerVersion) {
    assert.equal(
      regValue(uninstall, 'DisplayVersion'),
      installerVersion,
      '卸载列表：DisplayVersion',
    );
  }
  sameText(regValue(uninstall, 'DisplayIcon'), `"${exe}"`, '卸载列表：DisplayIcon');
  sameText(regValue(uninstall, 'InstallLocation'), `"${installDir}"`, '卸载列表：InstallLocation');
  sameText(
    regValue(uninstall, 'UninstallString'),
    `"${join(installDir, UNINSTALLER)}"`,
    '卸载列表：UninstallString',
  );
  assert.equal(regValue(uninstall, 'NoModify'), 1, '卸载列表：NoModify');
  assert.equal(regValue(uninstall, 'NoRepair'), 1, '卸载列表：NoRepair');
  assert.ok(Number(regValue(uninstall, 'EstimatedSize')) > 0, '卸载列表：EstimatedSize');

  sameText(
    regValue(subkey(snapshot[REG.product], PRODUCT)),
    installDir,
    'HKCU\\Software\\MagPDF\\MagPDF 的默认值（安装位置）',
  );

  const app = snapshot[REG.app];
  assert.ok(app, '没有“打开方式”的应用登记');
  assert.equal(regValue(app, 'FriendlyAppName'), PRODUCT, '应用登记：FriendlyAppName');
  assert.notEqual(regValue(subkey(app, 'SupportedTypes'), '.pdf'), undefined, '应用登记：.pdf');
  sameText(regValue(subkey(app, 'shell', 'open', 'command')), command, '应用登记：打开命令');

  const progId = snapshot[REG.progId];
  assert.ok(progId, '没有自己的 ProgID（MagPDF.PDF）');
  assert.ok(regValue(progId), 'ProgID 没有名字');
  sameText(regValue(subkey(progId, 'shell', 'open', 'command')), command, 'ProgID：打开命令');
  sameText(regValue(subkey(progId, 'DefaultIcon')), `"${exe}",0`, 'ProgID：图标');

  const openWith = subkey(snapshot[REG.pdf], 'OpenWithProgids');
  assert.equal(regValue(openWith, 'MagPDF.PDF'), '', '.pdf 的“打开方式”列表里没有 MagPDF.PDF');
}

/** 安装、卸载都不该动的：.pdf 的默认程序（FileExts 里有 UserChoice）、.pdf 键自己的默认值、自启动项。 */
function checkUntouched(before, after, label) {
  assert.deepEqual(
    normalize(after[REG.fileExts]),
    normalize(before[REG.fileExts]),
    `${label}：.pdf 的默认程序被改了`,
  );
  assert.deepEqual(
    normalize(after[REG.run]),
    normalize(before[REG.run]),
    `${label}：自启动项被改了`,
  );
  assert.equal(
    regValue(after[REG.pdf]),
    regValue(before[REG.pdf]),
    `${label}：.pdf 的默认值被改了`,
  );
}

function shortcutTarget(link) {
  return powershell(`(New-Object -ComObject WScript.Shell).CreateShortcut(${q(link)}).TargetPath`);
}

/** 开始菜单有快捷方式、指向装好的程序；静默安装不建桌面快捷方式。 */
function checkShortcuts(installDir) {
  assert.ok(existsSync(startMenuLink), `没有开始菜单快捷方式 ${startMenuLink}`);
  sameText(shortcutTarget(startMenuLink), join(installDir, MAIN_EXE), '开始菜单快捷方式指向');
  assert.ok(!existsSync(desktopLink), `静默安装不该建桌面快捷方式 ${desktopLink}`);
}

// --- 运行安装程序、卸载程序和装好的程序 ----------------------------------------------------------------------------

/**
 * 运行一个程序并等它退出，返回退出码；超时就结束它（是本脚本起的）并返回 'TIMEOUT'。
 * 参数串原样交给系统，不加引号：NSIS 的 /D= 必须是最后一个参数，路径不能带引号（路径里有空格也一样）。
 */
function runExe(exe, argLine, timeoutMs = 600_000) {
  const out = powershell(`
$p = Start-Process -FilePath ${q(exe)} -ArgumentList ${q(argLine)} -PassThru
$null = $p.Handle
if ($p.WaitForExit(${timeoutMs})) { $p.ExitCode } else { try { $p.Kill() } catch { }; 'TIMEOUT' }`);
  return out === 'TIMEOUT' ? out : Number(out);
}

/** 静默安装到 installDir。 */
function install(label, exe, installDir) {
  const code = runExe(exe, `/S /D=${installDir}`);
  assert.equal(code, 0, `${label}：安装程序的退出码是 ${code}，应该是 0`);
}

/** 卸载列表里 MagPDF 那一项（reg.exe 的路径写法）。 */
const UNINSTALL_KEY = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\MagPDF';

/** 注册表里有没有这个键（reg.exe 的路径写法，只读）。 */
function keyExists(path) {
  try {
    execFileSync('reg.exe', ['query', path], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

/** 起装好的程序打开样本，等画面出来。数据目录和 WebView2 的用户目录由 launchApp 指到临时目录，不碰真实的。 */
async function startInstalled(installDir) {
  const run = await launchApp(join(installDir, MAIN_EXE), [samplePdf]);
  try {
    const { browser, page } = await connect(run.port);
    await tilesSettled(page, 1);
    return { ...run, browser, page, engine: enginePid(run.app.pid) };
  } catch (error) {
    run.app.kill();
    throw error;
  }
}

/** 关掉 startInstalled 起的程序（发 WM_CLOSE，和点右上角的关闭按钮一样），等主进程和引擎都退出。 */
async function stopInstalled(run) {
  try {
    requestWindowClose(run.app.pid);
  } catch {
    run.app.kill();
  }
  await waitFor('程序退出', () => run.app.exitCode !== null || run.app.signalCode !== null, 15_000);
  await run.browser.close().catch(() => undefined);
  if (run.engine) await waitFor('引擎进程跟着退出', () => !isRunning(run.engine), 10_000);
  await sleep(500);
  await cleanUp(run.scratch);
}

/** 某个进程载入的某个模块的完整路径；没载入就是空串。 */
function loadedModule(pid, name) {
  return powershell(
    `$m = (Get-Process -Id ${Number(pid)}).Modules | Where-Object { $_.ModuleName -ieq ${q(name)} } | Select-Object -First 1\nif ($m) { $m.FileName }`,
  );
}

/** 装好的程序：样本打开了；引擎是安装目录里的，它载入的 pdfium.dll 也是安装目录里的。 */
async function checkInstalledProgram(run, installDir) {
  const documents = await run.page.evaluate(() => window.__magpdf.documents().length);
  assert.equal(documents, 1, '装好的程序没把样本打开');
  assert.ok(run.engine, '没找到装好的程序的引擎进程');
  sameText(
    loadedModule(run.engine, ENGINE_EXE),
    join(installDir, ENGINE_EXE),
    '引擎进程的程序文件',
  );
  sameText(
    loadedModule(run.engine, 'pdfium.dll'),
    join(installDir, 'pdfium.dll'),
    '引擎载入的 pdfium.dll',
  );
}

/**
 * 程序开着时：再装、卸载都被拒绝（静默模式不弹框，直接结束，退出码不是 0，NSIS 里脚本 Abort 是 2），
 * 安装目录里的文件原样不动。卸载程序加 `_?=` 让它原地运行、等它做完，这样才拿得到退出码。
 */
function checkRefusedWhileRunning(installDir) {
  const before = fingerprint(listFiles(installDir));
  const installCode = runExe(installer, `/S /D=${installDir}`);
  assert.ok(
    installCode !== 0 && installCode !== 'TIMEOUT',
    `程序开着时再装应该被拒绝，实际退出码 ${installCode}`,
  );
  const uninstallCode = runExe(join(installDir, UNINSTALLER), `/S _?=${installDir}`);
  assert.ok(
    uninstallCode !== 0 && uninstallCode !== 'TIMEOUT',
    `程序开着时卸载应该被拒绝，实际退出码 ${uninstallCode}`,
  );
  assert.deepEqual(fingerprint(listFiles(installDir)), before, '被拒绝以后安装目录里的文件变了');
  assert.ok(keyExists(UNINSTALL_KEY), '被拒绝以后卸载列表里的 MagPDF 不见了');
  return { installRefusedWith: installCode, uninstallRefusedWith: uninstallCode };
}

/** 把装好的程序交给 ocr.mjs 跑一遍识别流程（它自己起程序、自己建临时数据目录）。 */
function runOcr(exe) {
  const done = spawnSync(process.execPath, [join(here, 'ocr.mjs')], {
    env: { ...process.env, MAGPDF_DESKTOP_BIN: exe },
    stdio: 'inherit',
  });
  assert.equal(done.status, 0, `ocr.mjs 用装好的程序没跑通（退出码 ${done.status}）`);
}

// --- 流程 --------------------------------------------------------------------------------------------------------

const state = {
  sandbox: null,
  installDir: null,
  /** startInstalled 起的、还没关的程序 */
  run: null,
  /** 测试前的注册表快照 */
  before: null,
  /** 本脚本新建的数据目录 → 里面“别人的文件”的内容（清理时只删内容没变的） */
  dataMarkers: new Map(),
};
const result = { installer: basename(installer), version: installerVersion, steps: {} };

/** 放“别人的文件”：安装目录里三处；两个数据目录（开始前已经查过它们不存在）各建一个、里面放一个。 */
function placeForeignFiles(installDir) {
  for (const name of FOREIGN_IN_INSTALL) {
    const file = join(installDir, ...name.split('/'));
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, `别人的文件，安装和卸载都不能动：${name}\n`);
  }
  for (const dir of dataDirs) {
    mkdirSync(dir);
    const text = `别人的文件，卸载不能动：${dir}\n`;
    writeFileSync(join(dir, FOREIGN_NAME), text);
    state.dataMarkers.set(dir, text);
  }
}

/** 两个数据目录里“别人的文件”还在、内容没变，目录里也没多出别的东西。 */
function checkDataDirsUntouched() {
  for (const [dir, text] of state.dataMarkers) {
    assert.deepEqual(readdirSync(dir), [FOREIGN_NAME], `数据目录里的东西变了：${dir}`);
    assert.equal(
      readFileSync(join(dir, FOREIGN_NAME), 'utf8'),
      text,
      `数据目录里别人的文件被改了：${dir}`,
    );
  }
}

async function step(name, work) {
  const started = Date.now();
  const value = await work();
  const seconds = (Date.now() - started) / 1000;
  result.steps[name] = Number(seconds.toFixed(1));
  console.log(`通过：${name}（${seconds.toFixed(1)} 秒）`);
  return value;
}

async function main() {
  const staged = listFiles(options.staging);
  result.stagedFiles = staged.size;
  state.before = dumpRegistry(SNAPSHOT_KEYS);
  const beforeNormalized = normalizeAll(state.before);
  state.sandbox = mkdtempSync(join(tmpdir(), 'magpdf-installer-e2e-'));
  // 路径里有空格和中文：用户的用户名、自选的安装目录常常是这样
  const installDir = join(state.sandbox, '安装 目录', PRODUCT);
  state.installDir = installDir;
  placeForeignFiles(installDir);

  // 给了旧安装包：先装旧版本，下面的“安装”就是升级，旧版本才有的文件必须被清掉
  let goneNames = [];
  if (options.oldInstaller) {
    await step('旧版本安装', () => {
      install('旧版本', options.oldInstaller, installDir);
      goneNames = [...listFiles(installDir).keys()].filter(
        (name) => !staged.has(name) && name !== UNINSTALLER && !FOREIGN_IN_INSTALL.includes(name),
      );
      result.oldOnlyFiles = goneNames;
    });
  }

  const installed = await step('安装', () => {
    install('安装', installer, installDir);
    checkInstalledFiles('安装', installDir, staged, goneNames);
    const snapshot = dumpRegistry(SNAPSHOT_KEYS);
    checkInstalledRegistry(snapshot, installDir);
    checkUntouched(state.before, snapshot, '安装');
    checkShortcuts(installDir);
    return { snapshot: normalizeAll(snapshot) };
  });

  await step('用装好的程序打开文档', async () => {
    state.run = await startInstalled(installDir);
    await checkInstalledProgram(state.run, installDir);
  });
  result.whileRunning = await step('程序开着时再装、卸载都被拒绝', () =>
    checkRefusedWhileRunning(installDir),
  );
  await step('关掉程序', async () => {
    // 没关成功的话 state.run 留着，收尾时再关一次
    await stopInstalled(state.run);
    state.run = null;
  });
  if (!options.skipOcr) {
    await step('用装好的程序跑识别流程（ocr.mjs）', () => runOcr(join(installDir, MAIN_EXE)));
  }

  await step('覆盖安装', () => {
    install('覆盖安装', installer, installDir);
    checkInstalledFiles('覆盖安装', installDir, staged);
    assert.deepEqual(
      normalizeAll(dumpRegistry(SNAPSHOT_KEYS)),
      installed.snapshot,
      '覆盖安装以后注册表和第一次装完时不一样',
    );
    checkShortcuts(installDir);
  });

  await step('静默卸载', async () => {
    const uninstaller = join(installDir, UNINSTALLER);
    // 卸载程序先把自己复制到临时目录再运行那一份，原进程马上退出，所以要自己等它做完
    const code = runExe(uninstaller, '/S');
    assert.notEqual(code, 'TIMEOUT', '卸载程序没有退出');
    await waitFor(
      '卸载做完（卸载列表里的 MagPDF 和 uninstall.exe 都没了）',
      () => !existsSync(uninstaller) && !keyExists(UNINSTALL_KEY),
      120_000,
      500,
    );
    await sleep(2_000);
    checkUninstalledFiles(installDir);
    assert.deepEqual(
      normalizeAll(dumpRegistry(SNAPSHOT_KEYS)),
      beforeNormalized,
      '卸载以后注册表没有恢复到测试前的样子',
    );
    assert.ok(!existsSync(startMenuLink), `卸载后开始菜单快捷方式还在 ${startMenuLink}`);
    assert.ok(!existsSync(desktopLink), `卸载后桌面快捷方式还在 ${desktopLink}`);
    checkDataDirsUntouched();
  });
}

/** 收尾：关掉还开着的程序，还装着的卸载掉，删“别人的文件”和临时目录。返回没清干净的提示。 */
async function cleanup() {
  const notes = [];
  const attempt = async (what, work) => {
    try {
      await work();
    } catch (error) {
      notes.push(`${what}：${error?.message ?? error}`);
    }
  };

  if (state.run) {
    const run = state.run;
    state.run = null;
    await attempt('关装好的程序', () => stopInstalled(run).catch(() => run.app.kill()));
  }

  const { installDir, sandbox } = state;
  if (installDir && existsSync(join(installDir, UNINSTALLER))) {
    // 中途失败，装进去的还在：用它自己的卸载程序卸掉（_?= 原地运行并等它做完），再删它自己
    await attempt('卸载', () => {
      const code = runExe(join(installDir, UNINSTALLER), `/S _?=${installDir}`);
      if (code !== 0) notes.push(`清理时卸载程序的退出码是 ${code}`);
      rmSync(join(installDir, UNINSTALLER), { force: true });
    });
  }

  for (const [dir, text] of state.dataMarkers) {
    await attempt(`删数据目录 ${dir}`, () => {
      const marker = join(dir, FOREIGN_NAME);
      if (existsSync(marker) && readFileSync(marker, 'utf8') === text) rmSync(marker);
      // 里面还有别的东西就删不掉，留着，由提示报告
      rmdirSync(dir);
    });
  }

  const sandboxName = sandbox ? basename(sandbox) : '';
  if (
    sandbox &&
    resolve(dirname(sandbox)) === resolve(tmpdir()) &&
    sandboxName.startsWith('magpdf-installer-e2e-')
  ) {
    await attempt('删临时目录', () => rmSync(sandbox, { recursive: true, force: true }));
  }

  if (state.before) {
    await attempt('核对注册表', () => {
      const now = normalizeAll(dumpRegistry(SNAPSHOT_KEYS));
      const was = normalizeAll(state.before);
      for (const path of SNAPSHOT_KEYS) {
        if (JSON.stringify(now[path]) !== JSON.stringify(was[path])) {
          notes.push(`注册表没有恢复到测试前的样子，要手工清理：${path}`);
        }
      }
    });
  }
  return notes;
}

let failed = false;
try {
  await main();
} catch (error) {
  failed = true;
  console.error(error);
} finally {
  const notes = await cleanup();
  for (const note of notes) console.error(`清理：${note}`);
  if (notes.length > 0) failed = true;
}
if (failed) {
  console.error('安装包测试没有通过。');
  process.exitCode = 1;
} else {
  console.log(JSON.stringify(result));
}
