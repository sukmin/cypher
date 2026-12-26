# Cypher의 로컬 LLM 엔진(cypher-llm 폴더)을 만든다.
#
#   powershell -ExecutionPolicy Bypass -File llmhost\build.ps1 [-Out <폴더>] [-Work <작업 폴더>]
#
# 하는 일: crates\cypher-app\src\llm.rs에 적힌 판의 llama.cpp를 받아 SHA-256을 견주고, 라이선스 글과 함께 놓는다.
# 만든 폴더는 cypher.exe 옆에 둔다. 모델은 싣지 않는다(사용자가 항목에서 버튼으로 받는다). 받은 것은 작업 폴더에 남아 다음에는 다시 받지 않는다.
param(
    [string]$Out = "",
    [string]$Work = ""
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $here
if (-not $Out) { $Out = Join-Path $root 'target' }
if (-not $Work) { $Work = Join-Path $root 'target\cypher-llm-build' }
New-Item -ItemType Directory -Force $Work | Out-Null

# 판·주소·SHA-256은 앱이 쓰는 값 하나만 둔다.
$source = Get-Content (Join-Path $root 'crates\cypher-app\src\llm.rs') -Raw -Encoding UTF8
function Read-Value([string]$pattern) {
    $found = [regex]::Match($source, $pattern)
    if (-not $found.Success) { throw "llm.rs에서 값을 찾지 못했습니다: $pattern" }
    $found.Groups[1].Value
}

function Reset-Folder([string]$path) {
    if (Test-Path $path) { Remove-Item -Recurse -Force $path }
    New-Item -ItemType Directory -Force $path | Out-Null
}

# 파일을 받아 SHA-256을 견준다. 이미 받은 것이 맞으면 다시 받지 않는다.
function Get-Verified([string]$url, [string]$file, [string]$sha256) {
    if ((Test-Path $file) -and ((Get-FileHash $file -Algorithm SHA256).Hash -eq $sha256)) { return }
    Write-Host "받는 중: $url"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -Uri $url -OutFile "$file.part" -UseBasicParsing
    $got = (Get-FileHash "$file.part" -Algorithm SHA256).Hash
    if ($got -ne $sha256) {
        Remove-Item -Force "$file.part"
        throw "받은 파일의 SHA-256이 llm.rs와 다릅니다: $url ($got)"
    }
    Move-Item -Force "$file.part" $file
}

# ── 엔진 ──
$version = Read-Value 'const ENGINE_VERSION: &str = "([^"]+)"'
$zip = Join-Path $Work "llama-$version.zip"
Get-Verified (Read-Value 'const ENGINE_URL: &str = "([^"]+)"') $zip (Read-Value 'const ENGINE_SHA256: &str = "([^"]+)"')
$fresh = Join-Path $Work 'engine'
Reset-Folder $fresh
Expand-Archive -Path $zip -DestinationPath $fresh
# 앱이 쓰는 것은 모델 서버와 라이브러리뿐이다. 따로 도는 다른 프로그램은 뺀다.
$engine = Join-Path $Out 'cypher-llm'
Reset-Folder $engine
$server = Get-ChildItem $fresh -Recurse -Filter 'llama-server.exe' | Select-Object -First 1
if (-not $server) { throw '받은 엔진에 llama-server.exe가 없습니다.' }
Get-ChildItem $server.Directory.FullName -File |
    Where-Object { $_.Name -eq 'llama-server.exe' -or $_.Name -like 'LICENSE*' -or ($_.Extension -eq '.dll' -and $_.Name -notlike 'llama-*-impl.dll' -and $_.Name -ne 'ggml-rpc.dll') -or $_.Name -eq 'llama-server-impl.dll' } |
    Copy-Item -Destination $engine
Copy-Item (Join-Path $here 'licenses\*') $engine
Write-Host "만듦: $engine (llama.cpp $version)"
