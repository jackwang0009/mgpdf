#!/usr/bin/env node
// 生成安装包里的 THIRD-PARTY-NOTICES.txt（《开源许可与合规清单》第 1、4 节）。
//
//   node scripts/generate-notices.mjs [--out <文件>] [--check]
//
// 默认写到 target/installer/THIRD-PARTY-NOTICES.txt（不入库）。--check 只检查、不写文件。
// 输出是 UTF-8（不带 BOM）、CRLF；同样的许可全文只印一次，后面列出用它的组件。
//
// 读的东西：
//   - Rust 依赖：cargo metadata（只看 x86_64-pc-windows-msvc、两个程序 magpdf-desktop 和 magpdf-engine-proc 的
//     普通依赖，不看 dev、build 依赖），再用 cargo tree 对一遍实际链进这两个程序的包（cargo metadata 按整个
//     工作区合并 feature，会多出只有别的成员才用到的包），许可全文从 crate 源码目录里读；
//   - 界面的 npm 依赖：pnpm -r licenses list --json --prod；
//   - PDFium：third_party/pdfium-prebuilt 的 LICENSE 和 licenses/；
//   - 模型和字典：models/manifest.json 里 default 集的条目；
//   - 内置字体：assets/fonts/manifest.json 的来源和它们的许可全文（不要求字体文件已经做出来）；
//   - 其余（ONNX Runtime、Zint、ZXing-C++ 等）：scripts/notices-manual.json。
//
// 许可必须在 deny.toml 的白名单里；找不到许可全文、读不懂许可表达式的，都列出来，脚本以退出码 1 结束，什么也不写。
// 脚本不改白名单。白名单管不到的 C 库许可（IJG、AGG、HarfBuzz 的 Old MIT）按《开源许可与合规清单》2.1 的清单
// 写在 notices-manual.json 的 acceptedOutsideAllowList 里，运行时逐条打印出来，由发布负责人确认。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const TARGET_TRIPLE = 'x86_64-pc-windows-msvc';
const ROOT_PACKAGES = ['magpdf-desktop', 'magpdf-engine-proc'];
const CRATES_IO = 'registry+https://github.com/rust-lang/crates.io-index';
const USAGE = `用法：node scripts/generate-notices.mjs [--out <文件>] [--check]
  --out <文件>  输出位置，默认 target/installer/THIRD-PARTY-NOTICES.txt
  --check       只检查许可，不写文件`;

// ---------------------------------------------------------------------------------------------
// 小工具

function fail(message) {
  console.error(`generate-notices：${message}`);
  process.exit(2);
}

function parseArgs(argv) {
  const options = {
    out: join(repo, 'target', 'installer', 'THIRD-PARTY-NOTICES.txt'),
    check: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--out') {
      const value = argv[++i];
      if (!value) fail(`--out 后面要跟文件路径\n${USAGE}`);
      options.out = resolve(value);
    } else if (arg === '--check') {
      options.check = true;
    } else if (arg === '-h' || arg === '--help') {
      console.log(USAGE);
      process.exit(0);
    } else {
      fail(`不认识的参数：${arg}\n${USAGE}`);
    }
  }
  return options;
}

/** 仓库里的相对路径，斜杠统一成 /（显示用）。 */
const rel = (file) => relative(repo, file).split('\\').join('/');

function run(command, commandArgs) {
  const result = spawnSync(command, commandArgs, {
    cwd: repo,
    encoding: 'utf8',
    maxBuffer: 256 * 1024 * 1024,
    windowsHide: true,
    env: { ...process.env, CARGO_TERM_COLOR: 'never', NO_COLOR: '1' },
  });
  if (result.error) fail(`${command} 运行不了：${result.error.message}`);
  if (result.status !== 0) {
    fail(`${command} ${commandArgs.join(' ')} 失败（退出码 ${result.status}）：\n${result.stderr}`);
  }
  return result.stdout;
}

/** pnpm 在 Windows 上是 pnpm.cmd，Node 不能直接起 .cmd，经 cmd.exe 转一下。 */
function runPnpm(pnpmArgs) {
  if (process.platform === 'win32') {
    return run('cmd.exe', ['/d', '/s', '/c', ['pnpm', ...pnpmArgs].join(' ')]);
  }
  return run('pnpm', pnpmArgs);
}

/** 读文本文件：去 BOM；不是合法 UTF-8 时按 Windows-1252 读（老的许可文件里有）。 */
function decodeText(buffer) {
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(buffer);
  } catch {
    text = new TextDecoder('windows-1252').decode(buffer);
  }
  return text.replace(/^\uFEFF/, '');
}

const readText = (file) => decodeText(readFileSync(file));

/** 统一换行、去行尾空白、去首尾空行、压掉连续 3 行以上的空行。 */
function normalizeText(raw) {
  const text = raw
    .replaceAll('\0', '')
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) => line.replace(/[ \t\f\v]+$/, ''))
    .join('\n');
  return text
    .replace(/\n{3,}/g, '\n\n')
    .replace(/^\n+/, '')
    .replace(/\n+$/, '');
}

/** 判断“是同一份文本”的键：空白差别不算。 */
const textKey = (text) => text.replace(/\s+/g, ' ').trim();

/** 显示宽度：中日韩字符算 2。 */
function displayWidth(text) {
  let width = 0;
  for (const ch of text) {
    const code = ch.codePointAt(0);
    const wide =
      (code >= 0x1100 && code <= 0x115f) ||
      (code >= 0x2e80 && code <= 0xa4cf) ||
      (code >= 0xac00 && code <= 0xd7a3) ||
      (code >= 0xf900 && code <= 0xfaff) ||
      (code >= 0xfe30 && code <= 0xfe6f) ||
      (code >= 0xff00 && code <= 0xff60) ||
      (code >= 0xffe0 && code <= 0xffe6);
    width += wide ? 2 : 1;
  }
  return width;
}

/** 中文标点：不放在行首（禁止出现在行首的）和不放在行尾（开括号、开引号）。 */
const NOT_AT_LINE_START = '，。、；：！？）》】」』”’';
const NOT_AT_LINE_END = '（《【「『“‘';

/**
 * 把一段话折成每行不超过 width 的几行：连续的非中日韩字符（英文单词、网址，连同后面的空格）不拆开，
 * 中日韩字符一个一个地断；中文的收括号、句号不放行首，开括号不放行尾。
 */
function wrapProse(text, width, indent = '', hanging = indent) {
  const lines = [];
  let line = indent;
  let lineWidth = displayWidth(indent);
  const flush = () => {
    lines.push(line.replace(/\s+$/, ''));
    line = hanging;
    lineWidth = displayWidth(hanging);
  };
  const tokens = text.match(/[^\sᄀ-ᅟ⺀-꓏가-힣豈-﫿︰-﹯＀-｠￠-￦]+\s*|\s+|[\s\S]/gu) ?? [];
  for (const token of tokens) {
    const flushable =
      line.trim() !== '' &&
      !NOT_AT_LINE_START.includes(token[0]) &&
      !NOT_AT_LINE_END.includes(line.trimEnd().slice(-1));
    if (flushable && lineWidth + displayWidth(token.trimEnd()) > width) flush();
    if (line.trim() === '' && /^\s+$/.test(token)) continue;
    line += token;
    lineWidth += displayWidth(token);
  }
  if (line.trim() !== '') flush();
  return lines;
}

/** 把一串条目用“、”隔开折行（条目内部不断开）。 */
function wrapItems(items, width, indent) {
  const lines = [];
  let line = indent;
  let first = true;
  for (const item of items) {
    const piece = first ? item : `, ${item}`;
    if (!first && displayWidth(line) + displayWidth(piece) > width) {
      lines.push(`${line},`);
      line = indent + item;
    } else {
      line += piece;
    }
    first = false;
  }
  if (line.trim() !== '') lines.push(line);
  return lines;
}

// ---------------------------------------------------------------------------------------------
// 白名单（deny.toml）和 SPDX 许可表达式

function readAllowList() {
  const text = readFileSync(join(repo, 'deny.toml'), 'utf8');
  const section = /^\[licenses\]\s*$([\s\S]*?)(?=^\[|(?![\s\S]))/m.exec(text);
  if (!section) fail('deny.toml 里没有 [licenses] 段');
  const array = /^\s*allow\s*=\s*\[([\s\S]*?)\]/m.exec(section[1]);
  if (!array) fail('deny.toml 的 [licenses] 里没有 allow = [ ... ]');
  const withoutComments = array[1]
    .split('\n')
    .map((line) => line.replace(/#.*$/, ''))
    .join('\n');
  const items = [...withoutComments.matchAll(/"([^"]+)"/g)].map((m) => m[1].trim().toLowerCase());
  if (items.length === 0) fail('deny.toml 的白名单是空的');
  return new Set(items);
}

/** SPDX 表达式：OR、AND、WITH、括号；老写法里的“/”当 OR。 */
function parseSpdx(expression) {
  const tokens = expression.match(/\(|\)|\/|[A-Za-z0-9.+:_-]+/g) ?? [];
  let index = 0;
  const peek = () => tokens[index];
  const isWord = (token, word) => token !== undefined && token.toUpperCase() === word;
  function parseOr() {
    const items = [parseAnd()];
    while (isWord(peek(), 'OR') || peek() === '/') {
      index++;
      items.push(parseAnd());
    }
    return items.length === 1 ? items[0] : { op: 'OR', items };
  }
  function parseAnd() {
    const items = [parseAtom()];
    while (isWord(peek(), 'AND')) {
      index++;
      items.push(parseAtom());
    }
    return items.length === 1 ? items[0] : { op: 'AND', items };
  }
  function parseAtom() {
    const token = tokens[index++];
    if (token === '(') {
      const inner = parseOr();
      if (tokens[index++] !== ')') throw new Error('括号没配对');
      return inner;
    }
    if (token === undefined || token === ')' || token === '/' || /^(AND|OR|WITH)$/i.test(token)) {
      throw new Error(`此处应是许可标识，实际是 ${token ?? '结尾'}`);
    }
    let exception = null;
    if (isWord(peek(), 'WITH')) {
      index++;
      exception = tokens[index++];
      if (!exception) throw new Error('WITH 后面没有例外标识');
    }
    return { id: token.replace(/\+$/, ''), exception };
  }
  const tree = parseOr();
  if (index < tokens.length) throw new Error(`多余的内容：${tokens.slice(index).join(' ')}`);
  return tree;
}

/**
 * 在许可表达式里挑出要附文本的许可：
 *   allowedFn(key) → 'list'（在白名单里）| 'accepted'（清单接受）| false；haveFn(id) → 有没有这个许可的文本。
 * AND 要求各项都满足；OR 里每个“既允许又有文本”的选项都算选中（两种许可任选时，两份都附）。
 */
function evaluate(node, allowedFn, haveFn) {
  if (node.id !== undefined) {
    const key = node.exception ? `${node.id} WITH ${node.exception}` : node.id;
    const status = allowedFn(key);
    const covered = haveFn(node.id);
    const ok = status !== false && covered;
    return {
      allowed: status !== false,
      covered,
      use: ok ? [node.id.toLowerCase()] : [],
      denied: status === false ? [key] : [],
      accepted: ok && status === 'accepted' ? [key] : [],
    };
  }
  const kids = node.items.map((item) => evaluate(item, allowedFn, haveFn));
  if (node.op === 'AND') {
    return {
      allowed: kids.every((k) => k.allowed),
      covered: kids.every((k) => k.covered),
      use: kids.flatMap((k) => k.use),
      denied: kids.flatMap((k) => k.denied),
      accepted: kids.flatMap((k) => k.accepted),
    };
  }
  const good = kids.filter((k) => k.allowed && k.covered);
  const anyAllowed = kids.some((k) => k.allowed);
  return {
    allowed: anyAllowed,
    covered: good.length > 0,
    use: good.flatMap((k) => k.use),
    denied: anyAllowed ? [] : kids.flatMap((k) => k.denied),
    accepted: good.flatMap((k) => k.accepted),
  };
}

// ---------------------------------------------------------------------------------------------
// 许可文本：认类型、找文件

/** 按文字特征认出一份文本里有哪些许可（小写 SPDX 标识）。认不出返回空集合。行首的注释记号（// 或 *）先去掉。 */
function classify(text) {
  const c = text
    .split('\n')
    .map((line) => line.replace(/^\s*(\/\/+|\/?\*+|#+)\s?/, ''))
    .join(' ')
    .toLowerCase()
    .replace(/\s+/g, ' ');
  const ids = new Set();
  if (
    c.includes('apache license') &&
    /version 2\.0/.test(c) &&
    c.includes('terms and conditions for use, reproduction, and distribution')
  ) {
    ids.add('apache-2.0');
  }
  if (
    c.includes('permission is hereby granted, free of charge, to any person obtaining a copy') &&
    c.includes('the above copyright notice and this permission notice shall be included')
  ) {
    ids.add('mit');
  }
  const bsdBody =
    'redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met';
  if (c.includes(bsdBody)) {
    ids.add(
      /neither the name of|the names of its contributors may be used/.test(c)
        ? 'bsd-3-clause'
        : 'bsd-2-clause',
    );
  }
  const iscBody =
    'permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted';
  if (c.includes(iscBody)) {
    ids.add(
      c.includes(
        'provided that the above copyright notice and this permission notice appear in all copies',
      )
        ? 'isc'
        : '0bsd',
    );
  }
  if (
    c.includes(
      'permission is granted to anyone to use this software for any purpose, including commercial applications',
    ) &&
    c.includes('altered source versions must be plainly marked')
  ) {
    ids.add('zlib');
  }
  if (c.includes('unicode license v3')) ids.add('unicode-3.0');
  if (c.includes('unicode, inc. license agreement - data files and software'))
    ids.add('unicode-dfs-2016');
  if (/mozilla public license,? version 2\.0/.test(c)) ids.add('mpl-2.0');
  if (c.includes('this is free and unencumbered software released into the public domain'))
    ids.add('unlicense');
  if (c.includes('cc0 1.0 universal')) ids.add('cc0-1.0');
  if (c.includes('boost software license - version 1.0')) ids.add('bsl-1.0');
  if (c.includes('the freetype project license')) ids.add('ftl');
  if (c.includes('sil open font license')) ids.add('ofl-1.1');
  return ids;
}

const LICENSE_NAME = /^(licen[cs]e|copying|unlicen[cs]e|notice|copyright|patents)([-_. ].*)?$/i;
const NOT_A_LICENSE_FILE =
  /\.(spdx|rs|json|toml|ya?ml|html?|png|jpe?g|gif|svg|lock|in|sh|py|js|ts|c|h|cpp)$/i;
/** NOTICE、COPYRIGHT、第三方声明这类：不拿来算“许可文本齐了没有”，但有就一并附上。 */
const ATTRIBUTION_NAME = /^(notice|copyright|patents)([-_. ].*)?$|third[-_ ]?party/i;

function makeCandidate(file, text = readText(file)) {
  const name = basename(file);
  const normalized = normalizeText(text);
  return {
    label: name,
    text: normalized,
    ids: classify(normalized),
    attribution: ATTRIBUTION_NAME.test(name),
  };
}

/** 一个源码目录里的许可文件：名字像许可的文件，加上 licenses/ 子目录里的。 */
function discoverFiles(dir) {
  const found = [];
  const scan = (current, depth) => {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name);
      if (entry.isFile()) {
        const looksLikeLicense = depth === 1 || LICENSE_NAME.test(entry.name);
        if (looksLikeLicense && !NOT_A_LICENSE_FILE.test(entry.name)) found.push(full);
      } else if (entry.isDirectory() && depth === 0 && /^licen[cs]es?$/i.test(entry.name)) {
        scan(full, 1);
      }
    }
  };
  scan(dir, 0);
  return found.sort();
}

/** 从源文件的注释里摘一段（许可全文写在文件头注释里的情况）：从含 from 的行到含 to 的行，去注释记号和公共缩进。 */
function extractText(file, from, to, who) {
  const lines = readText(file).split(/\r?\n/);
  const start = lines.findIndex((line) => line.includes(from));
  const end = start < 0 ? -1 : lines.findIndex((line, i) => i >= start && line.includes(to));
  if (start < 0 || end < 0) {
    problem(who, `在 ${rel(file)} 里找不到要摘的许可全文（从“${from}”到“${to}”）`);
    return null;
  }
  const stripped = lines
    .slice(start, end + 1)
    .map((line) => line.replace(/^\s*(\/\/+|\*+(?!\/))\s?/, '').replace(/\s*\*\/\s*$/, ''));
  const indent = Math.min(
    ...stripped.filter((line) => line.trim() !== '').map((line) => /^\s*/.exec(line)[0].length),
  );
  return normalizeText(stripped.map((line) => line.slice(indent)).join('\n'));
}

// ---------------------------------------------------------------------------------------------
// 收集到的问题、提醒、组件

const problems = [];
const warnings = [];
const problem = (who, what) => problems.push({ who, what });
const warn = (who, what) => warnings.push({ who, what });

const allowList = readAllowList();
const manual = JSON.parse(readFileSync(join(repo, 'scripts', 'notices-manual.json'), 'utf8'));
const acceptedRefs = new Map(
  Object.entries(manual.acceptedOutsideAllowList ?? {}).map(([id, reason]) => [
    id.toLowerCase(),
    reason,
  ]),
);
/** 用到了的“白名单外、清单接受”的许可：id → 用它的组件名。 */
const acceptedUsed = new Map();

function allowedStatus(key) {
  const lower = key.toLowerCase();
  if (allowList.has(lower)) return 'list';
  if (acceptedRefs.has(lower)) return 'accepted';
  return false;
}

/**
 * 按许可表达式从候选文件里挑出要附的文本。
 * 返回 { texts, fallback }，出问题时记下问题并返回 null。
 */
function selectTexts(who, expression, candidates) {
  let tree;
  try {
    tree = parseSpdx(expression);
  } catch (error) {
    problem(who, `许可表达式“${expression}”读不懂：${error.message}`);
    return null;
  }
  const licenseFiles = candidates.filter((c) => !c.attribution);
  const have = new Set(licenseFiles.flatMap((c) => [...c.ids]));
  let result = evaluate(tree, allowedStatus, (id) => have.has(id.toLowerCase()));
  let fallback = false;
  if (result.allowed && !result.covered && licenseFiles.some((c) => c.ids.size === 0)) {
    // 有文件但认不出是哪种许可：按原文附上，让人看一眼
    fallback = true;
    result = evaluate(tree, allowedStatus, () => true);
  }
  if (!result.allowed) {
    problem(
      who,
      `许可“${expression}”不在 deny.toml 的白名单里（不在的：${[...new Set(result.denied)].join('、')}）`,
    );
    return null;
  }
  if (!result.covered) {
    const names = candidates.map((c) => c.label).join('、') || '一个都没有';
    problem(who, `找不到许可“${expression}”的全文（找到的许可相关文件：${names}）`);
    return null;
  }
  const use = new Set(result.use);
  const texts = candidates.filter(
    (c) => c.attribution || [...c.ids].some((id) => use.has(id)) || (fallback && c.ids.size === 0),
  );
  for (const key of result.accepted) {
    const users = acceptedUsed.get(key) ?? new Set();
    users.add(who);
    acceptedUsed.set(key, users);
  }
  if (fallback) {
    const unknown = texts.filter((c) => c.ids.size === 0).map((c) => c.label);
    warn(who, `认不出 ${unknown.join('、')} 是哪种许可，按原文附上（登记的许可是“${expression}”）`);
  }
  return { texts, use: [...use], fallback };
}

/** 所有组件：{ kind: rust|npm|native|model|font, name, version, texts, usage?, url?, note?, expression } */
const components = [];
/** 要整篇附在文件最后的东西。 */
const attachments = [];
/** 要写明源码获取方式的 MPL-2.0 组件。 */
const mplComponents = [];

function addComponent(entry, selection) {
  if (!selection) return null;
  const component = { ...entry, texts: selection.texts, use: selection.use };
  components.push(component);
  if (selection.use.includes('mpl-2.0')) mplComponents.push(component);
  return component;
}

function readVersion(spec, who) {
  if (typeof spec === 'string') return spec;
  const file = join(repo, spec.file);
  if (!existsSync(file)) {
    problem(who, `取版本号的文件不存在：${spec.file}`);
    return '?';
  }
  const match = new RegExp(spec.regex, spec.flags ?? 'm').exec(readText(file));
  if (!match) {
    problem(who, `在 ${spec.file} 里按 ${spec.regex} 取不出版本号`);
    return '?';
  }
  return match[1].trim();
}

// ---------------------------------------------------------------------------------------------
// Rust 依赖

function collectRust() {
  const metadata = JSON.parse(
    run('cargo', [
      'metadata',
      '--format-version',
      '1',
      '--locked',
      '--filter-platform',
      TARGET_TRIPLE,
    ]),
  );
  const packages = new Map(metadata.packages.map((p) => [p.id, p]));
  const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]));
  const roots = metadata.packages.filter((p) => !p.source && ROOT_PACKAGES.includes(p.name));
  if (roots.length !== ROOT_PACKAGES.length) {
    fail(`cargo metadata 里找不到 ${ROOT_PACKAGES.join('、')}`);
  }
  // 从两个程序出发，只走普通依赖（dep_kinds 里有 kind 为 null 的）
  const reachable = new Set();
  const stack = roots.map((p) => p.id);
  while (stack.length > 0) {
    const id = stack.pop();
    if (reachable.has(id)) continue;
    reachable.add(id);
    for (const dep of nodes.get(id)?.deps ?? []) {
      if (dep.dep_kinds.some((kind) => kind.kind === null)) stack.push(dep.pkg);
    }
  }
  // cargo tree 说实际链进这两个程序的
  const tree = run('cargo', [
    'tree',
    ...ROOT_PACKAGES.flatMap((name) => ['-p', name]),
    '-e',
    'normal',
    '--target',
    TARGET_TRIPLE,
    '--prefix',
    'none',
    '--locked',
  ]);
  const linked = new Set(
    tree
      .split(/\r?\n/)
      .map((line) =>
        line
          .replace(/ \(.*$/, '')
          .replace(/ \*$/, '')
          .trim(),
      )
      .filter(Boolean),
  );
  const known = new Set(metadata.packages.map((p) => `${p.name} v${p.version}`));
  for (const entry of linked) {
    if (!known.has(entry)) problem('cargo tree', `${entry} 在 cargo metadata 里找不到`);
  }
  const used = [...reachable]
    .map((id) => packages.get(id))
    .filter((p) => linked.has(`${p.name} v${p.version}`));
  for (const entry of linked) {
    if (!used.some((p) => `${p.name} v${p.version}` === entry)) {
      problem('cargo tree', `${entry} 实际链进了程序，但从两个程序出发走普通依赖到不了它`);
    }
  }
  const external = used
    .filter((p) => p.source)
    .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
  const stats = { reachable: reachable.size, linked: used.length, external: external.length };

  const overrides = manual.crateTextOverrides ?? {};
  const deferred = [];
  for (const pkg of external) {
    const who = `Rust ${pkg.name} ${pkg.version}`;
    if (pkg.source !== CRATES_IO) {
      problem(who, `来源不是 crates.io：${pkg.source}`);
      continue;
    }
    const dir = dirname(pkg.manifest_path);
    const files = discoverFiles(dir);
    if (pkg.license_file) {
      const declared = resolve(dir, pkg.license_file);
      if (existsSync(declared) && !files.includes(declared)) files.push(declared);
    }
    const candidates = files.map((file) => makeCandidate(file));
    const entry = {
      kind: 'rust',
      name: pkg.name,
      version: pkg.version,
      expression: pkg.license ?? '',
      url: `https://crates.io/crates/${pkg.name}/${pkg.version}`,
      repository: pkg.repository ?? '',
    };
    if (!pkg.license) {
      problem(who, 'Cargo.toml 没写 license');
      continue;
    }
    const override = overrides[pkg.name];
    const hasLicenseFile = candidates.some((c) => !c.attribution);
    if (override && hasLicenseFile && !override.alsoWhenFilesExist) {
      warn(who, '包里已经带了许可文件，notices-manual.json 里对它的补充可以删了');
    }
    if (override && (!hasLicenseFile || override.alsoWhenFilesExist)) {
      if (override.textsOfCrate) {
        deferred.push({ pkg, entry, candidates, override, who });
        continue;
      }
      const extra = [];
      for (const file of override.files ?? []) extra.push(makeCandidate(join(repo, file)));
      if (override.extractFromCrate) {
        const { file, from, to } = override.extractFromCrate;
        const text = extractText(join(dir, file), from, to, who);
        if (text) extra.push(makeCandidate(join(dir, file), text));
      }
      candidates.push(...extra);
      entry.note = override.reason;
    }
    if (candidates.length === 0) {
      problem(who, `找不到许可文件（license = “${pkg.license}”）`);
      continue;
    }
    addComponent(entry, selectTexts(who, pkg.license, candidates));
  }
  // 第二遍：许可全文取自别的 crate 的
  for (const { pkg, entry, candidates, override, who } of deferred) {
    const donor = components.find((c) => c.kind === 'rust' && c.name === override.textsOfCrate);
    if (!donor) {
      problem(
        who,
        `notices-manual.json 说许可全文取自 ${override.textsOfCrate}，但它不在这次的依赖里`,
      );
      continue;
    }
    candidates.push(...donor.texts.filter((t) => !t.attribution));
    entry.note = override.reason;
    addComponent(entry, selectTexts(who, pkg.license, candidates));
  }
  const names = new Set(external.map((p) => p.name));
  for (const name of Object.keys(overrides)) {
    if (!names.has(name))
      warn(`Rust ${name}`, '它已经不在依赖里，notices-manual.json 里对它的补充可以删了');
  }
  return stats;
}

// ---------------------------------------------------------------------------------------------
// 界面（npm）依赖

function collectNpm() {
  const data = JSON.parse(runPnpm(['-r', 'licenses', 'list', '--json', '--prod']));
  let count = 0;
  const seen = new Set();
  for (const [group, packages] of Object.entries(data)) {
    for (const pkg of packages) {
      pkg.versions.forEach((version, index) => {
        const id = `${pkg.name}@${version}`;
        if (seen.has(id)) return;
        seen.add(id);
        count++;
        const who = `npm ${pkg.name} ${version}`;
        const expression = pkg.license ?? group;
        const dir = pkg.paths[index] ?? pkg.paths[0];
        if (!dir || !existsSync(dir)) {
          problem(who, `装好的包目录不存在（${dir}），先运行 pnpm install`);
          return;
        }
        const candidates = discoverFiles(dir).map((file) => makeCandidate(file));
        if (candidates.length === 0) {
          problem(who, `找不到许可文件（license = “${expression}”）`);
          return;
        }
        addComponent(
          {
            kind: 'npm',
            name: pkg.name,
            version,
            expression,
            url: `https://www.npmjs.com/package/${pkg.name}/v/${version}`,
          },
          selectTexts(who, expression, candidates),
        );
      });
    }
  }
  return count;
}

// ---------------------------------------------------------------------------------------------
// PDFium、手工清单里的组件、模型和字典

function collectPdfium() {
  const spec = manual.pdfium;
  const dir = join(repo, spec.dir);
  const licenseFile = join(dir, 'LICENSE');
  const licensesDir = join(dir, 'licenses');
  const who = `PDFium（${spec.dir}）`;
  if (!existsSync(licenseFile) || !existsSync(licensesDir)) {
    problem(
      who,
      `缺 ${spec.dir}/LICENSE 或 ${spec.dir}/licenses/：先运行 scripts/fetch-pdfium-prebuilt.ps1`,
    );
    return;
  }
  const version = readVersion(spec.version, who);
  const main = makeCandidate(licenseFile);
  addComponent(
    {
      kind: 'native',
      name: spec.name,
      version,
      expression: spec.license,
      url: spec.url,
      usage: spec.usage,
    },
    selectTexts(who, spec.license, [main]),
  );
  const present = new Set(
    readdirSync(licensesDir).filter((name) => statSync(join(licensesDir, name)).isFile()),
  );
  for (const name of spec.identicalToLicense ?? []) {
    present.delete(name);
    const file = join(licensesDir, name);
    if (existsSync(file) && textKey(normalizeText(readText(file))) !== textKey(main.text)) {
      problem(who, `licenses/${name} 应该和 LICENSE 一样，现在不一样了：手工清单要重新看一遍`);
    }
  }
  for (const library of spec.libraries) {
    const libWho = `PDFium 自带 ${library.name}`;
    const files = library.files.filter((name) => present.has(name));
    for (const name of library.files) present.delete(name);
    if (files.length === 0) {
      warn(libWho, `licenses/ 里没有 ${library.files.join('、')}，这份 PDFium 没带它，不列`);
      continue;
    }
    const candidates = files.map((name) => makeCandidate(join(licensesDir, name)));
    addComponent(
      {
        kind: 'native',
        name: library.name,
        version: '（随 PDFium）',
        expression: library.license,
        usage: `PDFium 自带，来自 licenses/${files.join('、')}`,
      },
      selectTexts(libWho, library.license, candidates),
    );
  }
  for (const name of present) {
    problem(
      who,
      `licenses/${name} 在手工清单（pdfium.libraries）里没有条目：先看它是什么库、什么许可，再补进 scripts/notices-manual.json`,
    );
  }
}

function collectManual() {
  for (const spec of manual.components) {
    const who = spec.name;
    const candidates = [];
    for (const file of spec.files ?? []) {
      const full = join(repo, file);
      if (!existsSync(full)) {
        problem(who, `许可文件不存在：${file}（子模块没拉？）`);
        continue;
      }
      candidates.push(makeCandidate(full));
    }
    if (spec.textExtract) {
      const { file, from, to } = spec.textExtract;
      const full = join(repo, file);
      if (!existsSync(full)) {
        problem(who, `要摘许可全文的文件不存在：${file}（子模块没拉？）`);
      } else {
        const text = extractText(full, from, to, who);
        if (text) candidates.push(makeCandidate(full, text));
      }
    }
    for (const attachment of spec.attachments ?? []) {
      const full = join(repo, attachment.file);
      if (!existsSync(full)) {
        problem(who, `附件不存在：${attachment.file}`);
        continue;
      }
      attachments.push({
        title: attachment.title,
        text: normalizeText(readText(full)),
        owner: spec.name,
      });
    }
    if (candidates.length === 0) {
      if (!problems.some((p) => p.who === who)) problem(who, '没有许可文本');
      continue;
    }
    addComponent(
      {
        kind: 'native',
        name: spec.name,
        version: readVersion(spec.version, who),
        expression: spec.license,
        url: spec.url,
        usage: spec.usage,
        note: spec.note,
      },
      selectTexts(who, spec.license, candidates),
    );
  }
}

function collectModels() {
  const manifest = JSON.parse(readFileSync(join(repo, 'models', 'manifest.json'), 'utf8'));
  const defaults = manifest.models.filter((m) => (m.sets ?? []).includes('default'));
  if (defaults.length === 0) problem('models/manifest.json', 'default 集里一个模型也没有');
  for (const model of defaults) {
    const who = `模型 ${model.id}`;
    const standard = manual.standardTexts?.[model.license];
    if (!standard || !existsSync(join(repo, standard))) {
      problem(
        who,
        `没有 ${model.license} 的标准许可文本：在 notices-manual.json 的 standardTexts 里补上`,
      );
      continue;
    }
    addComponent(
      {
        kind: 'model',
        name: model.id,
        version: '',
        expression: model.license,
        usage: `${model.kind === 'dict' ? '字典' : '模型'}（models/${model.file}）：${model.purpose}`,
        note: `来源：${model.origin}；版本：${model.version}`,
      },
      selectTexts(who, model.license, [makeCandidate(join(repo, standard))]),
    );
  }
  return defaults.length;
}

/** 内置字体按来源列：版权行、装进去的是哪几个文件、改没改过。OFL 全文取 assets/fonts/licenses/ 里的。 */
function collectFonts() {
  const dir = join(repo, 'assets', 'fonts');
  const manifest = JSON.parse(readFileSync(join(dir, 'manifest.json'), 'utf8'));
  for (const source of manifest.sources) {
    const who = `字体 ${source.name}`;
    const fonts = manifest.fonts.filter((f) => f.source === source.id);
    if (fonts.length === 0) {
      problem(who, 'assets/fonts/manifest.json 里没有用它做的字体');
      continue;
    }
    const license = join(dir, source.licenseFile);
    if (!existsSync(license)) {
      problem(who, `缺许可全文：assets/fonts/${source.licenseFile}`);
      continue;
    }
    const families = [...new Set(fonts.map((f) => f.familyZh))].join('、');
    const files = fonts.map((f) => `fonts/${f.file}`).join('、');
    const changed = fonts.some((f) => f.modified)
      ? '改过：裁到常用字集，去掉字形提示和竖排表等用不着的内容，按保留字体名的规定改了名；字形轮廓没改'
      : '原样分发，一个字节没改';
    addComponent(
      {
        kind: 'font',
        name: source.name,
        version: source.version,
        expression: source.license,
        url: source.homepage,
        usage: `内置字体“${families}”（${files}）`,
        note: `${changed}。版权行：${source.copyright.replace(/\n/g, ' ')}`,
      },
      selectTexts(who, source.license, [makeCandidate(license)]),
    );
  }
  return manifest.sources.length;
}

// ---------------------------------------------------------------------------------------------
// 输出

const LICENSE_NAMES = {
  'apache-2.0': 'Apache License 2.0',
  mit: 'MIT License',
  'bsd-3-clause': 'BSD 3-Clause License',
  'bsd-2-clause': 'BSD 2-Clause License',
  isc: 'ISC License',
  zlib: 'zlib License',
  'unicode-3.0': 'Unicode License v3',
  'unicode-dfs-2016': 'Unicode License (DFS-2016)',
  'mpl-2.0': 'Mozilla Public License 2.0',
  ftl: 'FreeType Project License',
  'cc0-1.0': 'CC0 1.0',
  'bsl-1.0': 'Boost Software License 1.0',
  'ofl-1.1': 'SIL Open Font License 1.1',
  unlicense: 'The Unlicense',
  '0bsd': 'BSD Zero Clause License',
};
const FAMILY_ORDER = Object.keys(LICENSE_NAMES);
const KIND_TITLES = {
  native: '原生库',
  model: '模型和字典',
  font: '内置字体',
  rust: 'Rust 依赖',
  npm: '界面（npm）依赖',
};

/** 文本里第一行版权声明（“Copyright (c) 2014 某某”这样的），放进标题里好找；没有返回空串。 */
function copyrightLine(text) {
  for (const line of text.split('\n')) {
    if (
      /^\s*(Copyright\s+(\(c\)|\(C\)|©|\d|[A-Z])|\(c\)|\(C\)|©)/.test(line) &&
      !/[{[]/.test(line)
    ) {
      const clean = line.trim().replace(/\s*<[^>]*>/g, '');
      return clean.length > 64 ? `${clean.slice(0, 63)}…` : clean;
    }
  }
  return '';
}

function buildBlocks() {
  const blocks = new Map();
  for (const component of components) {
    for (const text of component.texts) {
      const key = textKey(text.text);
      let block = blocks.get(key);
      if (!block) {
        block = {
          text: text.text,
          ids: new Set(),
          attribution: text.attribution,
          label: text.label,
          members: [],
        };
        blocks.set(key, block);
      }
      for (const id of text.ids) block.ids.add(id);
      if (!block.members.includes(component)) block.members.push(component);
    }
  }
  const list = [...blocks.values()];
  const rank = (block) => {
    if (block.attribution) return 1000;
    const index = FAMILY_ORDER.findIndex((id) => block.ids.has(id));
    return index < 0 ? 500 : index;
  };
  list.sort(
    (a, b) =>
      rank(a) - rank(b) ||
      b.members.length - a.members.length ||
      a.text.length - b.text.length ||
      a.text.localeCompare(b.text),
  );
  return list;
}

function blockTitle(block) {
  if (block.attribution) return `声明文件 ${block.label}（${block.members[0].name}）`;
  const names = FAMILY_ORDER.filter((id) => block.ids.has(id)).map((id) => LICENSE_NAMES[id]);
  const holder =
    block.ids.has('apache-2.0') || block.ids.has('mpl-2.0') ? '' : copyrightLine(block.text);
  const firstLine =
    block.text
      .split('\n')
      .find((line) => line.trim() !== '')
      ?.trim()
      .slice(0, 64) ?? '';
  const name = names.length > 0 ? names.join(' + ') : firstLine;
  return holder ? `${name} — ${holder}` : name;
}

function memberLine(component) {
  const version = component.version && component.version !== '-' ? ` ${component.version}` : '';
  const parts = [`${component.name}${version}`];
  if (component.usage) parts.push(component.usage);
  if (component.note) parts.push(component.note);
  if (component.url) parts.push(component.url);
  return parts.join(' — ');
}

function renderBlock(block, number) {
  const rule = '-'.repeat(78);
  const lines = [rule, `[${number}] ${blockTitle(block)}`, rule, '', block.text, ''];
  lines.push('使用以上文本的组件 / Components using the text above：');
  for (const kind of ['native', 'model', 'font', 'rust', 'npm']) {
    const members = block.members.filter((m) => m.kind === kind);
    if (members.length === 0) continue;
    lines.push('', `  ${KIND_TITLES[kind]}（${members.length}）`);
    if (kind === 'rust' || kind === 'npm') {
      const items = members.map((m) => `${m.name} ${m.version}`);
      lines.push(...wrapItems(items, 100, '    '));
    } else {
      for (const member of members)
        lines.push(...wrapProse(`- ${memberLine(member)}`, 100, '    ', '      '));
    }
  }
  lines.push('');
  return lines;
}

function projectVersion() {
  const cargo = readFileSync(join(repo, 'Cargo.toml'), 'utf8');
  const match = /^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(cargo);
  if (!match) fail('Cargo.toml 的 [workspace.package] 里没有 version');
  return match[1];
}

function renderDocument(blocks, counts) {
  const heavy = '='.repeat(78);
  const version = projectVersion();
  const out = [];
  const section = (title) => out.push(heavy, title, heavy, '');
  out.push(
    heavy,
    'MagPDF 第三方许可声明 / Third-Party Notices for MagPDF',
    `MagPDF ${version}`,
    heavy,
    '',
  );
  out.push(
    ...wrapProse(
      'MagPDF 随安装包分发了下面这些第三方软件、模型、字体和数据。它们各自按自己的许可证提供，许可证全文和版权声明都在本文件里。同样的许可证全文只印一次，后面列出使用它的组件。一个组件如果允许使用者在几种许可证里任选一种（例如“MIT OR Apache-2.0”），会列在它每一种许可证的下面。',
      78,
    ),
    '',
    ...wrapProse(
      'This product includes third-party software, models, fonts and data. Each component is provided under its own license; the license texts and copyright notices are reproduced in this file. Every distinct license text is printed once, followed by the list of the components that use it. A component offered under a choice of licenses (for example "MIT OR Apache-2.0") is listed under each of them.',
      78,
    ),
    '',
    ...wrapProse(
      `本文件列出：Rust 依赖 ${counts.rust} 个、界面（npm）依赖 ${counts.npm} 个、原生库 ${counts.native} 个、模型和字典 ${counts.model} 个、内置字体 ${counts.font} 款，共 ${blocks.length} 份许可全文。`,
      78,
    ),
    '',
  );
  out.push(
    '内容 / Contents',
    '  1. 不在本安装包里的部分',
    '  2. 致谢 / Acknowledgements',
    '  3. 源代码的获取方式 / Source code availability',
    '  4. 许可全文和使用它们的组件 / License texts and the components that use them',
  );
  attachments.forEach((a, i) => out.push(`  附录 ${String.fromCharCode(65 + i)}. ${a.title}`));
  out.push('');

  section('1. 不在本安装包里的部分');
  for (const note of manual.notShipped ?? []) out.push(...wrapProse(`- ${note}`, 78, '', '  '));
  out.push('');

  section('2. 致谢 / Acknowledgements');
  for (const line of manual.acknowledgements ?? [])
    out.push(...wrapProse(`- ${line}`, 78, '', '  '));
  out.push('');

  section('3. 源代码的获取方式 / Source code availability');
  out.push(
    ...wrapProse(
      '下面这些组件的许可（MPL-2.0）要求写明源代码的获取方式。MagPDF 没有修改它们；用的是未修改的发布版本，源代码在下面的地址。',
      78,
    ),
    '',
  );
  for (const component of mplComponents.sort((a, b) => a.name.localeCompare(b.name))) {
    const source = component.repository ? `；项目主页 ${component.repository}` : '';
    out.push(
      ...wrapProse(
        `- ${component.name} ${component.version}（MPL-2.0）：源代码 ${component.url}${source}`,
        78,
        '',
        '  ',
      ),
    );
  }
  for (const offer of manual.sourceOffers ?? []) {
    const owner = components.find((c) => c.name === offer.component);
    if (!owner)
      fail(`notices-manual.json 的 sourceOffers 里写的组件“${offer.component}”不在这次的组件里`);
    const text = offer.text.replaceAll('{version}', owner.version);
    out.push(...wrapProse(`- ${offer.name}（${offer.license}）：${text}`, 78, '', '  '));
  }
  out.push('');

  section('4. 许可全文和使用它们的组件 / License texts and the components that use them');
  blocks.forEach((block, index) => out.push(...renderBlock(block, index + 1)));

  attachments.forEach((attachment, i) => {
    section(`附录 ${String.fromCharCode(65 + i)}. ${attachment.title}`);
    out.push(attachment.text, '');
  });
  return out.join('\n');
}

// ---------------------------------------------------------------------------------------------
// 主流程

const options = parseArgs(process.argv.slice(2));
const rustStats = collectRust();
const npmCount = collectNpm();
collectPdfium();
collectManual();
const modelCount = collectModels();
const fontCount = collectFonts();

if (problems.length > 0) {
  console.error(
    `许可声明没有生成：有 ${problems.length} 处问题要先处理（脚本不会改 deny.toml 的白名单）：`,
  );
  for (const { who, what } of problems) console.error(`  - ${who}：${what}`);
  process.exit(1);
}

const blocks = buildBlocks();
const counts = {
  rust: components.filter((c) => c.kind === 'rust').length,
  npm: components.filter((c) => c.kind === 'npm').length,
  native: components.filter((c) => c.kind === 'native').length,
  model: components.filter((c) => c.kind === 'model').length,
  font: components.filter((c) => c.kind === 'font').length,
};
const noticeText = renderDocument(blocks, counts);
const bytes = Buffer.from(`${noticeText.replace(/\n/g, '\r\n')}\r\n`, 'utf8');

if (!options.check) {
  mkdirSync(dirname(options.out), { recursive: true });
  writeFileSync(options.out, bytes);
}

console.log(
  `许可声明：Rust 依赖 ${counts.rust} 个（cargo metadata 可达 ${rustStats.reachable} 个，cargo tree 实际链进程序的 ${rustStats.linked} 个，其中外部 ${rustStats.external} 个）、` +
    `npm ${counts.npm}/${npmCount} 个、原生库 ${counts.native} 个、模型和字典 ${counts.model}/${modelCount} 个、内置字体 ${counts.font}/${fontCount} 款；许可全文 ${blocks.length} 份。`,
);
console.log(
  options.check
    ? '只检查，没有写文件。'
    : `已写 ${options.out}（${(bytes.length / 1024).toFixed(0)} KB，UTF-8、CRLF）。`,
);
if (acceptedUsed.size > 0) {
  console.log('不在 deny.toml 白名单里、按清单接受的许可（请发布负责人确认）：');
  for (const [key, users] of acceptedUsed) {
    console.log(`  - ${key}：${[...users].join('、')}；${acceptedRefs.get(key.toLowerCase())}`);
  }
}
for (const { who, what } of warnings) console.log(`提醒：${who}：${what}`);
