# 按 assets/fonts/manifest.json 下载原字体、核对、裁字改名，做出内置字体（方案 5.4；开源许可与合规清单 2.4）。
#
# 用法（Windows PowerShell 5.1 和 PowerShell 7 都可以）：
#   pwsh scripts/build-fonts.ps1                       # 做到 assets\fonts\（开发运行和打安装包都从这里拿）
#   pwsh scripts/build-fonts.ps1 -Verify               # 只核对做好的字体和下过的原字体，不下载，不用 Python
#   pwsh scripts/build-fonts.ps1 -OutDir target\x\out  # 做到别的目录
#   pwsh scripts/build-fonts.ps1 -Force                # 已经做好了也重做
#   pwsh scripts/build-fonts.ps1 -SampleDir target\x   # 顺带给每款字体画一张样张
#   pwsh scripts/build-fonts.ps1 -UpdateManifest       # 换了原字体版本或改了裁法：把做出来的大小和校验值写回清单
# 代理：读环境变量 HTTPS_PROXY。
# 需要 Python 3.10 及以上（-Python 可指定用哪个）；用到的包装进 target\fonts-build\venv，不动系统里的 Python。
# 原字体下到 target\fonts-build\download\（-DownloadDir 可改），下过且校验对得上的不再下。
param(
    [string]$OutDir,
    [string]$DownloadDir,
    [string]$Python,
    [string]$SampleDir,
    [ValidateRange(1, 4)]
    [int]$Jobs = 4,
    [switch]$Verify,
    [switch]$Force,
    [switch]$UpdateManifest
)
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$repo = Split-Path $PSScriptRoot -Parent
$assets = Join-Path $repo 'assets\fonts'
$tools = Join-Path $PSScriptRoot 'fonts'
$work = Join-Path $repo 'target\fonts-build'
$manifestPath = Join-Path $assets 'manifest.json'

function Resolve-FullPath([string]$path) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($path).TrimEnd('\')
}

function Read-Manifest {
    Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
}

function Get-Sha256([string]$path) {
    (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Test-FileOk([string]$path, [string]$sha256, [long]$size) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return $false }
    if ((Get-Item -LiteralPath $path).Length -ne $size) { return $false }
    return (Get-Sha256 $path) -eq $sha256
}

# 做好的字体里，缺了的或和清单对不上的那些（文件名）
function Get-BadOutputs($manifest) {
    foreach ($font in $manifest.fonts) {
        if (-not (Test-FileOk (Join-Path $OutDir $font.file) $font.sha256 $font.size)) { $font.file }
    }
}

function Save-Source($source) {
    $dest = Join-Path $DownloadDir $source.file
    if (Test-FileOk $dest $source.sha256 $source.size) {
        Write-Host "原字体已下载：$($source.name) $($source.version)"
        return
    }
    New-Item -ItemType Directory -Force -Path $DownloadDir | Out-Null
    $part = "$dest.part"
    $curlArgs = @('-sS', '-L', '--fail', '--retry', '3', '--retry-delay', '2', '-o', $part, $source.url)
    if ($env:HTTPS_PROXY) { $curlArgs = @('-x', $env:HTTPS_PROXY) + $curlArgs }
    Write-Host "下载 $($source.url)"
    & curl.exe @curlArgs
    if ($LASTEXITCODE -ne 0) { throw "下载失败（exit $LASTEXITCODE）：$($source.url)" }
    if (-not (Test-FileOk $part $source.sha256 $source.size)) {
        $actual = Get-Sha256 $part
        Remove-Item -LiteralPath $part -Force
        throw "下载的文件和清单对不上：$($source.name)，SHA-256 应为 $($source.sha256)，实际 $actual"
    }
    Move-Item -LiteralPath $part -Destination $dest -Force
}

function Find-Python {
    $candidates = @()
    if ($Python) { $candidates += , @($Python) }
    else { $candidates += , @('py', '-3'); $candidates += , @('python') }
    foreach ($candidate in $candidates) {
        if (-not (Get-Command $candidate[0] -ErrorAction SilentlyContinue)) { continue }
        $rest = @($candidate | Select-Object -Skip 1)
        $enough = & $candidate[0] @rest -c 'import sys; print(sys.version_info >= (3, 10))'
        if ($LASTEXITCODE -eq 0 -and $enough -eq 'True') { return $candidate }
    }
    throw '找不到 Python 3.10 及以上版本。装好后再运行，或用 -Python 指定 python.exe'
}

# 建虚拟环境、装固定版本的包（装过的话 pip 不联网）
function Get-VenvPython {
    $venv = Join-Path $work 'venv'
    $exe = Join-Path $venv 'Scripts\python.exe'
    if (-not (Test-Path -LiteralPath $exe)) {
        $base = @(Find-Python)
        $rest = @($base | Select-Object -Skip 1)
        & $base[0] @rest -m venv $venv | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "建虚拟环境失败（exit $LASTEXITCODE）" }
    }
    & $exe -I -m pip install --disable-pip-version-check --quiet -r (Join-Path $tools 'requirements.txt') | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "安装 Python 包失败（exit $LASTEXITCODE）" }
    return $exe
}

if (-not $OutDir) { $OutDir = $assets }
if (-not $DownloadDir) { $DownloadDir = Join-Path $work 'download' }
$OutDir = Resolve-FullPath $OutDir
$DownloadDir = Resolve-FullPath $DownloadDir
$manifest = Read-Manifest

foreach ($source in $manifest.sources) {
    if (-not (Test-Path -LiteralPath (Join-Path $assets $source.licenseFile))) {
        throw "缺许可全文：assets\fonts\$($source.licenseFile)"
    }
}

if ($Verify) {
    $ok = $true
    foreach ($source in $manifest.sources) {
        $path = Join-Path $DownloadDir $source.file
        if (-not (Test-Path -LiteralPath $path)) {
            Write-Host "原字体没下载（重做字体时才用得到）：$($source.file)"
        } elseif (Test-FileOk $path $source.sha256 $source.size) {
            Write-Host "对得上 $($source.file)"
        } else {
            Write-Warning "原字体和清单对不上：$path"
            $ok = $false
        }
    }
    $bad = @(Get-BadOutputs $manifest)
    foreach ($font in $manifest.fonts) {
        if ($bad -contains $font.file) { Write-Warning "缺失或和清单对不上：$(Join-Path $OutDir $font.file)" }
        else { Write-Host "对得上 $($font.file)" }
    }
    if (-not $ok -or $bad.Count) {
        Write-Host '核对没通过。重做：scripts\build-fonts.ps1（原字体对不上的先删掉）'
        exit 1
    }
    Write-Host "核对通过。字体目录：$OutDir"
    exit 0
}

$venvPython = $null
if ($Force -or $UpdateManifest -or @(Get-BadOutputs $manifest).Count) {
    foreach ($source in $manifest.sources) { Save-Source $source }
    $venvPython = Get-VenvPython
    $buildArgs = @(
        '-I', '-X', 'utf8', (Join-Path $tools 'build_fonts.py'),
        '--manifest', $manifestPath, '--tgh', (Join-Path $assets 'tgh-2013.txt'),
        '--downloads', $DownloadDir, '--out', $OutDir, '--jobs', $Jobs
    )
    if ($UpdateManifest) { $buildArgs += '--update-manifest' }
    & $venvPython @buildArgs
    if ($LASTEXITCODE -ne 0) { throw "做字体失败（exit $LASTEXITCODE）" }
    $manifest = Read-Manifest
    $bad = @(Get-BadOutputs $manifest)
    if ($bad.Count) { throw "做出来的字体和清单对不上：$($bad -join '、')" }
} else {
    Write-Host '字体已经做好，和清单一致（要重做加 -Force）'
}

if ($SampleDir) {
    if (-not $venvPython) { $venvPython = Get-VenvPython }
    & $venvPython -I -X utf8 (Join-Path $tools 'samples.py') --manifest $manifestPath --fonts $OutDir --out (Resolve-FullPath $SampleDir)
    if ($LASTEXITCODE -ne 0) { throw "画样张失败（exit $LASTEXITCODE）" }
}

$total = ($manifest.fonts | Measure-Object -Property size -Sum).Sum
Write-Host ('全部就绪：{0} 个字体文件共 {1:N1} MiB，在 {2}' -f @($manifest.fonts).Count, ($total / 1MB), $OutDir)
