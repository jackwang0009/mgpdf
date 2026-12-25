# 打 Windows 安装包（NSIS，当前用户安装，不要管理员权限）。
#
# 用法（在仓库里任意位置运行，Windows PowerShell 5.1 即可）：
#   powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1 -SignCommand 'signtool sign /fd sha256 /td sha256 /tr http://timestamp.digicert.com /a %1'
#
# 做的事（任何一步不对就停下来，说明原因）：
#   1. 检查前提：third_party/pdfium-prebuilt 是我们的修补版（SOURCE.txt 里 flavor=mag）、
#      models/ 里清单 default 集的模型和字典齐全且 SHA-256 对得上、ONNX Runtime 文件齐全、
#      找得到 VC++ 运行库（随编译工具装的可再分发文件，放在程序旁边，用户不用另外装）、
#      assets/fonts/ 里清单列的内置字体齐全且 SHA-256 对得上（scripts\build-fonts.ps1 做的）；
#   2. 编界面（vite）、引擎（magpdf-engine.exe）、桌面程序（magpdf-desktop.exe，带 tauri/custom-protocol）；
#   3. 生成第三方许可声明 THIRD-PARTY-NOTICES.txt（scripts/generate-notices.mjs）和用户手册 user-manual.html
#      （scripts/generate-manual.mjs，由 docs/用户手册.md 生成，帮助 >「用户手册」打开它）；
#   4. 把要装进去的文件摆进暂存目录 target\installer\staging\，核对 pdfium.dll 和 third_party/pdfium-prebuilt 的是同一份；
#   5. 用 Tauri 打包（tauri bundle，只出 NSIS），安装包复制到 target\installer\MagPDF-<版本>-setup.exe；
#   6. 打印安装包的路径、大小、SHA-256，和装进去的每个文件的大小。
#
# 暂存目录里的程序可以直接运行、测试（apps/desktop/e2e/smoke.mjs 等用 MAGPDF_DESKTOP_BIN 指过去）。
# 这个脚本不会运行做出来的安装程序。
#
# 程序编在 target\release。那里的程序正开着（文件被占用，写不进去）时，先设环境变量 CARGO_TARGET_DIR 编到别的目录，
# 例如 $env:CARGO_TARGET_DIR = 'D:\...\target\rel2'；安装包还是出在 target\installer。
#
# 第一次打包时 Tauri 会自己从 GitHub 下载 NSIS 和它的插件，放在 %LOCALAPPDATA%\tauri，所以要能连上 GitHub。
# 签名：不给 -SignCommand 就不签名（最后会提醒）。给了就原样传给 Tauri 的 bundle.windows.signCommand：
# 命令里用 %1 代表要签名的文件；Tauri 按空格拆命令，所以命令和参数里不能有空格，复杂的签名写成脚本再在这里调用。
# 这个签名参数还没有真的签过一次包（没有证书），第一次用的时候要看一下结果。
[CmdletBinding()]
param(
    [string]$SignCommand = '',
    # VC++ 运行库的可再分发目录（里面直接是 msvcp140.dll 等）；不给就用这台电脑上最新的 Visual Studio / 生成工具里的
    [string]$VcRedistDir = ''
)

$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$installerDir = Join-Path $repo 'target\installer'
$staging = Join-Path $installerDir 'staging'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$started = Get-Date

function Write-Step([string]$text) {
    Write-Host ''
    Write-Host "==> $text" -ForegroundColor Cyan
}

function Get-Sha256([string]$path) {
    (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Format-Size([long]$bytes) {
    '{0:N0} 字节（{1:N2} MiB）' -f $bytes, ($bytes / 1MB)
}

# 读 key=value 形式的文本文件（SOURCE.txt）。
function Read-KeyValueFile([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { throw "找不到 $path" }
    $result = @{}
    foreach ($line in (Get-Content -LiteralPath $path -Encoding UTF8)) {
        $index = $line.IndexOf('=')
        if ($index -gt 0) { $result[$line.Substring(0, $index).Trim()] = $line.Substring($index + 1).Trim() }
    }
    return $result
}

# 运行原生程序：输出同时显示并存进 target\installer 下的日志；退出码不是 0 就抛错。
# 原生程序写到 stderr 的进度行（cargo 就这样）在 PowerShell 5.1 里会变成错误记录，所以这里临时把错误处理改成“继续”。
function Invoke-Native([string]$exe, [string[]]$arguments, [string]$logName) {
    $log = Join-Path $installerDir $logName
    Write-Host ('    ' + $exe + ' ' + ($arguments -join ' '))
    Write-Host "    日志：$log"
    [System.IO.File]::WriteAllText($log, '', $utf8NoBom)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $exe @arguments 2>&1 | ForEach-Object {
            # stderr 的行在 PowerShell 5.1 里是 ErrorRecord；空行会显示成类型名，换回空行
            $line = if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { [string]$_ }
            if ($line -eq 'System.Management.Automation.RemoteException') { $line = '' }
            Write-Host $line
            [System.IO.File]::AppendAllText($log, $line + "`r`n", $utf8NoBom)
        }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
    if ($code -ne 0) { throw "命令失败（退出码 $code）：$exe $($arguments -join ' ')（输出在 $log）" }
}

# 删目录前的保险：只准删 target\installer 下面的东西。
function Assert-UnderInstallerDir([string]$path) {
    $full = [System.IO.Path]::GetFullPath($path)
    $root = [System.IO.Path]::GetFullPath($installerDir).TrimEnd('\') + '\'
    if (-not $full.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "拒绝删除 target\installer 以外的路径：$full"
    }
}

New-Item -ItemType Directory -Force -Path $installerDir | Out-Null

# --- 第 1 部分：检查前提 ---------------------------------------------------------------------------------------
Write-Step '检查前提'

foreach ($tool in 'cargo', 'pnpm', 'node') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "找不到 $tool，先装好并放进 PATH" }
}
if (-not (Test-Path -LiteralPath (Join-Path $repo 'node_modules'))) {
    throw '没有 node_modules，先在仓库根目录运行 pnpm install'
}

# 设了 PDFIUM_PREBUILT_DIR，cargo 链接的就不是 third_party/pdfium-prebuilt 里这份了，下面的检查就没有意义。
if ($env:PDFIUM_PREBUILT_DIR) {
    throw "环境变量 PDFIUM_PREBUILT_DIR 设成了 $($env:PDFIUM_PREBUILT_DIR)：先清掉它再打包，免得链接的和检查的不是同一份 PDFium"
}

# PDFium：默认链接的必须是我们的修补版（flavor=mag），原版装不上去修改灰度、CMYK、专色之类的页面。
$pdfiumDir = Join-Path $repo 'third_party\pdfium-prebuilt'
$source = Read-KeyValueFile (Join-Path $pdfiumDir 'SOURCE.txt')
if ($source['flavor'] -ne 'mag') {
    throw "third_party/pdfium-prebuilt 不是我们的修补版（SOURCE.txt 里 flavor=$($source['flavor'])，要求 mag）。先运行 scripts\fetch-pdfium-prebuilt.ps1"
}
$prebuiltDll = Join-Path $pdfiumDir 'bin\pdfium.dll'
if (-not (Test-Path -LiteralPath $prebuiltDll)) { throw "找不到 $prebuiltDll" }
$prebuiltSha = Get-Sha256 $prebuiltDll
if ($source['dll_sha256'] -and ($source['dll_sha256'].ToLowerInvariant() -ne $prebuiltSha)) {
    throw "$prebuiltDll 的 SHA-256（$prebuiltSha）和 SOURCE.txt 里记的 dll_sha256（$($source['dll_sha256'])）不一样，重新运行 scripts\fetch-pdfium-prebuilt.ps1"
}
Write-Host "    PDFium：flavor=mag，pdfium.dll SHA-256 $prebuiltSha"

# 模型：清单里 default 集的模型和字典都要在，大小和 SHA-256 都对得上。
$manifestPath = Join-Path $repo 'models\manifest.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$modelEntries = @($manifest.models)
$wanted = [ordered]@{}   # 清单里的相对路径 -> 清单条目
foreach ($entry in $modelEntries) {
    if (@($entry.sets) -contains 'default') {
        $wanted[[string]$entry.file] = $entry
        if ($entry.dict) {
            $dictEntry = $modelEntries | Where-Object { $_.file -eq $entry.dict } | Select-Object -First 1
            if (-not $dictEntry) { throw "清单里 $($entry.id) 的字典 $($entry.dict) 没有对应的条目" }
            $wanted[[string]$entry.dict] = $dictEntry
        }
    }
}
if ($wanted.Count -eq 0) { throw 'models/manifest.json 里没有 default 集的模型' }
foreach ($relative in $wanted.Keys) {
    $entry = $wanted[$relative]
    $path = Join-Path $repo ('models\' + ($relative -replace '/', '\'))
    if (-not (Test-Path -LiteralPath $path)) { throw "缺模型文件 $relative，先运行 models\fetch-models.ps1" }
    if ((Get-Item -LiteralPath $path).Length -ne [long]$entry.size) {
        throw "模型文件 $relative 的大小不对（清单 $($entry.size) 字节），运行 models\fetch-models.ps1 -Force"
    }
    if ((Get-Sha256 $path) -ne ([string]$entry.sha256).ToLowerInvariant()) {
        throw "模型文件 $relative 的 SHA-256 和清单对不上，运行 models\fetch-models.ps1 -Force"
    }
}
Write-Host "    模型和字典：$($wanted.Count) 个，大小和 SHA-256 都和清单一致"

# ONNX Runtime：清单里 extract 列的文件都要在，版本号文件和清单一致。装进包里的是 DLL 和许可文件，不含 VERSION_NUMBER。
$runtime = $manifest.runtime
$ortDir = Join-Path $repo 'models\onnxruntime'
$ortInstalled = @()
foreach ($item in @($runtime.extract)) {
    $relative = [string]$item.to
    $path = Join-Path $repo ('models\' + ($relative -replace '/', '\'))
    if (-not (Test-Path -LiteralPath $path)) { throw "缺 $relative，先运行 models\fetch-models.ps1" }
    if ((Split-Path -Leaf $relative) -ne 'VERSION_NUMBER') { $ortInstalled += $relative }
}
$versionFile = Join-Path $ortDir 'VERSION_NUMBER'
if ((Get-Content -LiteralPath $versionFile -Raw).Trim() -ne [string]$runtime.version) {
    throw "models\onnxruntime 的版本和清单（$($runtime.version)）不一致，运行 models\fetch-models.ps1 -Force"
}
Write-Host "    ONNX Runtime $($runtime.version)：$($ortInstalled.Count) 个文件"

# 内置字体：assets/fonts/manifest.json 列的字体都要做好，大小和 SHA-256 对得上（字体不入库，由 scripts\build-fonts.ps1 做）。
# 装进程序旁边 fonts\ 的还有清单本身和许可全文。
$fontsDir = Join-Path $repo 'assets\fonts'
$fontsManifest = Get-Content -LiteralPath (Join-Path $fontsDir 'manifest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$fontFiles = New-Object System.Collections.Generic.List[string]   # 相对 assets\fonts 的路径
$fontFiles.Add('manifest.json')
foreach ($font in @($fontsManifest.fonts)) {
    $path = Join-Path $fontsDir $font.file
    if (-not (Test-Path -LiteralPath $path)) { throw "缺内置字体 $($font.file)，先运行 scripts\build-fonts.ps1" }
    if ((Get-Item -LiteralPath $path).Length -ne [long]$font.size -or
        (Get-Sha256 $path) -ne ([string]$font.sha256).ToLowerInvariant()) {
        throw "内置字体 $($font.file) 和 assets\fonts\manifest.json 对不上，运行 scripts\build-fonts.ps1"
    }
    $fontFiles.Add([string]$font.file)
}
foreach ($fontSource in @($fontsManifest.sources)) {
    $license = ([string]$fontSource.licenseFile) -replace '/', '\'
    if (-not (Test-Path -LiteralPath (Join-Path $fontsDir $license))) { throw "缺字体许可全文 assets\fonts\$license" }
    $fontFiles.Add($license)
}
Write-Host "    内置字体：$(@($fontsManifest.fonts).Count) 个文件，大小和 SHA-256 都和清单一致"

# VC++ 运行库：引擎和 onnxruntime.dll 动态链接它，干净的 Windows 上没有，缺了引擎起不来。把用到的几个 DLL 放在程序旁边
# （微软允许随软件分发这些文件；程序所在目录先于系统目录），不用管理员权限，也不用用户另外装。
$vcRuntimeNames = @('msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll')
if (-not $VcRedistDir) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { throw '找不到 vswhere.exe，没法定位 VC++ 运行库，用 -VcRedistDir 指定' }
    $vsRoot = & $vswhere -latest -products * -property installationPath
    if (-not $vsRoot) { throw '这台电脑上没有 Visual Studio 或生成工具，用 -VcRedistDir 指定 VC++ 运行库的目录' }
    $found = Get-ChildItem -Path (Join-Path $vsRoot 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\msvcp140.dll') -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.VersionInfo.FileVersion } -Descending | Select-Object -First 1
    if (-not $found) { throw "$vsRoot 里没有 VC++ 运行库的可再分发文件（VC\Redist\MSVC），用 -VcRedistDir 指定" }
    $VcRedistDir = $found.DirectoryName
}
foreach ($name in $vcRuntimeNames) {
    $path = Join-Path $VcRedistDir $name
    if (-not (Test-Path -LiteralPath $path)) { throw "VC++ 运行库目录 $VcRedistDir 里没有 $name" }
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
        throw "$path 没有有效的微软签名（$($signature.Status)），不装进包里"
    }
}
$vcVersion = (Get-Item -LiteralPath (Join-Path $VcRedistDir 'msvcp140.dll')).VersionInfo.FileVersion
Write-Host "    VC++ 运行库 $vcVersion：$($vcRuntimeNames.Count) 个文件，微软签名有效（$VcRedistDir）"

# 版本：取工作区版本（Cargo.toml 的 [workspace.package]）。
$cargoToml = Get-Content -LiteralPath (Join-Path $repo 'Cargo.toml') -Raw -Encoding UTF8
$versionMatch = [regex]::Match($cargoToml, '(?ms)^\[workspace\.package\]\s.*?^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) { throw '读不出 Cargo.toml 里 [workspace.package] 的 version' }
$version = $versionMatch.Groups[1].Value
Write-Host "    版本：$version"

# --- 第 2 部分：编译、许可声明 ---------------------------------------------------------------------------------
Write-Step '编界面、引擎、桌面程序'
$env:CARGO_INCREMENTAL = '0'
Invoke-Native 'pnpm' @('--filter', '@magpdf/desktop', 'build') 'build-ui.log'
Invoke-Native 'cargo' @('build', '--release', '-p', 'magpdf-engine-proc') 'build-engine.log'
# 发布版要带 tauri/custom-protocol，界面才从程序里读；不带的话窗口会去连开发服务器，是一片空白
Invoke-Native 'cargo' @('build', '--release', '-p', 'magpdf-desktop', '--features', 'tauri/custom-protocol') 'build-desktop.log'

# cargo 和 Tauri 都认 CARGO_TARGET_DIR，这里跟着它走
$targetDir = Join-Path $repo 'target'
if ($env:CARGO_TARGET_DIR) {
    $targetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($env:CARGO_TARGET_DIR)
    # 打包时换了当前目录，相对路径会指到别处
    $env:CARGO_TARGET_DIR = $targetDir
}
$release = Join-Path $targetDir 'release'
$desktopExe = Join-Path $release 'magpdf-desktop.exe'
$engineExe = Join-Path $release 'magpdf-engine.exe'
$builtDll = Join-Path $release 'pdfium.dll'
foreach ($built in $desktopExe, $engineExe, $builtDll) {
    if (-not (Test-Path -LiteralPath $built)) { throw "编译完了，但找不到 $built" }
}

Write-Step '生成第三方许可声明'
$notices = Join-Path $installerDir 'THIRD-PARTY-NOTICES.txt'
Invoke-Native 'node' @('scripts\generate-notices.mjs', '--out', $notices) 'build-notices.log'

Write-Step '生成用户手册'
$manual = Join-Path $installerDir 'user-manual.html'
Invoke-Native 'node' @('scripts\generate-manual.mjs', '--out', $manual) 'build-manual.log'

# --- 第 3 部分：摆暂存目录 -------------------------------------------------------------------------------------
Write-Step '摆暂存目录 target\installer\staging'
if (Test-Path -LiteralPath $staging) {
    Assert-UnderInstallerDir $staging
    Remove-Item -LiteralPath $staging -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $staging | Out-Null

$stagedFiles = New-Object System.Collections.Generic.List[object]
function Add-Staged([string]$sourcePath, [string]$relative) {
    $dest = Join-Path $staging $relative
    $dir = Split-Path -Parent $dest
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    Copy-Item -LiteralPath $sourcePath -Destination $dest -Force
    $stagedFiles.Add([pscustomobject]@{ Path = $relative; Size = (Get-Item -LiteralPath $dest).Length })
}

Add-Staged $desktopExe 'magpdf-desktop.exe'
Add-Staged $engineExe 'magpdf-engine.exe'
Add-Staged $builtDll 'pdfium.dll'
foreach ($name in $vcRuntimeNames) { Add-Staged (Join-Path $VcRedistDir $name) $name }
Add-Staged $notices 'THIRD-PARTY-NOTICES.txt'
Add-Staged $manual 'user-manual.html'
Add-Staged $manifestPath 'models\manifest.json'
foreach ($relative in $wanted.Keys) {
    $local = 'models\' + ($relative -replace '/', '\')
    Add-Staged (Join-Path $repo $local) $local
}
foreach ($relative in $ortInstalled) {
    $local = 'models\' + ($relative -replace '/', '\')
    Add-Staged (Join-Path $repo $local) $local
}
foreach ($relative in $fontFiles) { Add-Staged (Join-Path $fontsDir $relative) ('fonts\' + $relative) }

# 摆进去的 pdfium.dll 必须和 third_party/pdfium-prebuilt 里的是同一份（编译目录里的可能是换库之前留下的旧文件）
$stagedDllSha = Get-Sha256 (Join-Path $staging 'pdfium.dll')
if ($stagedDllSha -ne $prebuiltSha) {
    throw "$builtDll（$stagedDllSha）和 third_party/pdfium-prebuilt/bin/pdfium.dll（$prebuiltSha）不是同一份。运行 cargo clean -p pdfium-sys 后重新打包"
}

# 摆进去的程序和 DLL 用到的 VC++ 运行库都要在暂存目录里（换编译器、换 ONNX Runtime 之后可能多用一个）。
# DLL 的导入表里写的是文件名，直接在文件内容里找。
$latin1 = [System.Text.Encoding]::GetEncoding(28591)
$needed = New-Object System.Collections.Generic.SortedSet[string]
foreach ($file in (Get-ChildItem -LiteralPath $staging -Recurse -File | Where-Object { $_.Extension -in '.exe', '.dll' })) {
    $content = $latin1.GetString([System.IO.File]::ReadAllBytes($file.FullName))
    foreach ($match in [regex]::Matches($content, '(?i)\b(?:msvcp|vcruntime|concrt|vccorlib|vcomp)140[0-9a-z_]*\.dll')) {
        [void]$needed.Add($match.Value.ToLowerInvariant())
    }
}
$absent = @($needed | Where-Object { -not (Test-Path -LiteralPath (Join-Path $staging $_)) })
if ($absent.Count -gt 0) {
    throw "程序用到了这些 VC++ 运行库文件，但没有装进包里：$($absent -join '、')。加进脚本的 `$vcRuntimeNames"
}
Write-Host "    暂存目录：$($stagedFiles.Count) 个文件；pdfium.dll 和 third_party/pdfium-prebuilt 的是同一份；用到的 VC++ 运行库都在：$(@($needed) -join '、')"

# --- 第 4 部分：打包 -------------------------------------------------------------------------------------------
Write-Step '打包（tauri bundle，只出 NSIS）'
# 资源映射不写进 tauri.conf.json：tauri-build 编译桌面程序时会按它去找文件，暂存目录不在的时候编译就失败了。
# 这里临时写一份配置，用 --config 合并进去（只在打包这一步用）。主程序 Tauri 自己从编译目录取（已核对和暂存目录里的一样）。
$resources = [ordered]@{}
$resources[(Join-Path $staging 'magpdf-engine.exe')] = 'magpdf-engine.exe'
$resources[(Join-Path $staging 'pdfium.dll')] = 'pdfium.dll'
foreach ($name in $vcRuntimeNames) { $resources[(Join-Path $staging $name)] = $name }
$resources[(Join-Path $staging 'THIRD-PARTY-NOTICES.txt')] = 'THIRD-PARTY-NOTICES.txt'
$resources[(Join-Path $staging 'user-manual.html')] = 'user-manual.html'
$resources[(Join-Path $staging 'models')] = 'models'
$resources[(Join-Path $staging 'fonts')] = 'fonts'
$bundleSection = [ordered]@{ resources = $resources }
if ($SignCommand) { $bundleSection['windows'] = [ordered]@{ signCommand = $SignCommand } }
$bundleConfig = [ordered]@{ bundle = $bundleSection }
$bundleConfigPath = Join-Path $installerDir 'bundle-config.json'
[System.IO.File]::WriteAllText($bundleConfigPath, ($bundleConfig | ConvertTo-Json -Depth 8), $utf8NoBom)

$bundleDir = Join-Path $release 'bundle\nsis'
if (Test-Path -LiteralPath $bundleDir) {
    Get-ChildItem -LiteralPath $bundleDir -Filter '*-setup.exe' | Remove-Item -Force
}
Push-Location (Join-Path $repo 'apps\desktop')
try {
    # --no-binary-patching：不改写编译目录里的 magpdf-desktop.exe，装进包里的和暂存目录里测过的是同一份
    Invoke-Native 'pnpm' @('exec', 'tauri', 'bundle', '--verbose', '--bundles', 'nsis', '--no-binary-patching', '--config', $bundleConfigPath) 'build-bundle.log'
} finally {
    Pop-Location
}

$bundled = Get-ChildItem -LiteralPath $bundleDir -Filter '*-setup.exe' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $bundled) { throw "打包完了，但 $bundleDir 里没有安装包" }

# 主程序没被改过（签名除外）
$stagedMain = Join-Path $staging 'magpdf-desktop.exe'
if ((Get-Sha256 $desktopExe) -ne (Get-Sha256 $stagedMain)) {
    if ($SignCommand) {
        Copy-Item -LiteralPath $desktopExe -Destination $stagedMain -Force
        Write-Host '    主程序被签了名，暂存目录里的那份也换成签名后的'
    } else {
        throw "$desktopExe 在打包时被改过，和暂存目录里的不一样：装进包里的不是测过的那份"
    }
}

# 包里的文件清单和暂存目录一致：Tauri 生成的 installer.nsi 里 File /a 的每一行都对得上暂存目录里的文件
$nsi = Get-Content -LiteralPath (Join-Path $release 'nsis\x64\installer.nsi') -Raw -Encoding UTF8
$inPackage = @([regex]::Matches($nsi, 'File /a "/oname=([^"]+)"') | ForEach-Object { $_.Groups[1].Value.ToLowerInvariant() }) | Sort-Object
$expected = @($stagedFiles | Where-Object { $_.Path -ne 'magpdf-desktop.exe' } | ForEach-Object { $_.Path.ToLowerInvariant() }) | Sort-Object
if ((@($inPackage) -join '|') -ne (@($expected) -join '|')) {
    throw ("安装包里的文件和暂存目录对不上。包里：`n  " + (@($inPackage) -join "`n  ") + "`n暂存目录里（不含主程序）：`n  " + (@($expected) -join "`n  "))
}

$final = Join-Path $installerDir "MagPDF-$version-setup.exe"
Copy-Item -LiteralPath $bundled.FullName -Destination $final -Force

# --- 第 5 部分：报告 -------------------------------------------------------------------------------------------
Write-Step '完成'
$finalItem = Get-Item -LiteralPath $final
Write-Host "安装包：  $final"
Write-Host "大小：    $(Format-Size $finalItem.Length)"
Write-Host "SHA-256： $(Get-Sha256 $final)"
Write-Host ''
Write-Host '装进去的文件（装到 %LOCALAPPDATA%\Programs\MagPDF，安装程序另外生成 uninstall.exe）：'
$totalSize = 0L
foreach ($file in ($stagedFiles | Sort-Object Path)) {
    Write-Host ('  {0,14:N0}  {1}' -f $file.Size, $file.Path)
    $totalSize += $file.Size
}
Write-Host ('  {0,14:N0}  合计 {1} 个文件' -f $totalSize, $stagedFiles.Count)
Write-Host ''
if ($SignCommand) {
    Write-Host ('签名状态：' + (Get-AuthenticodeSignature -LiteralPath $final).Status + '（自己再核对一下）')
} else {
    Write-Warning '没有签名：Windows SmartScreen 会拦这个安装包（“Windows 已保护你的电脑”），用户要点“更多信息”再点“仍要运行”。发给别人之前要签名，见《发布手册》。'
}
Write-Host ('用时 {0:N0} 秒' -f ((Get-Date) - $started).TotalSeconds)
