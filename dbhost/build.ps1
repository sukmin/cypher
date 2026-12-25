# Cypher의 DB 실행 환경(cypher-db 폴더)을 만든다.
#
#   powershell -ExecutionPolicy Bypass -File dbhost\build.ps1 [-Out <폴더>] [-Work <작업 폴더>]
#
# 하는 일: Temurin JDK와 JDBC 드라이버를 받아(drivers.json에 적힌 SHA-256과 견줌) 중계 프로그램(src)을 컴파일하고,
# 필요한 모듈만 남긴 Java 실행 환경과 함께 cypher-db.exe로 묶는다. 만든 폴더는 cypher.exe 옆에 둔다.
# 이 PC에 Java가 없어도 된다(받은 JDK로 만든다). 받은 것은 작업 폴더에 남아 다음에는 다시 받지 않는다.
param(
    [string]$Out = "",
    [string]$Work = ""
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $here
if (-not $Out) { $Out = Join-Path $root 'target\cypher-db' }
if (-not $Work) { $Work = Join-Path $root 'target\cypher-db-build' }
$cache = Join-Path $Work 'cache'
New-Item -ItemType Directory -Force $cache | Out-Null
$spec = Get-Content (Join-Path $here 'drivers.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$tar = Join-Path $env:SystemRoot 'System32\tar.exe'

function Assert-Ran([string]$what) {
    if ($LASTEXITCODE -ne 0) { throw "$what 실패 (종료 코드 $LASTEXITCODE)" }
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
        throw "받은 파일의 SHA-256이 drivers.json과 다릅니다: $url ($got)"
    }
    Move-Item -Force "$file.part" $file
}

# ── JDK ──
$mark = $spec.jdk.sha256.Substring(0, 12)
$jdkZip = Join-Path $cache "jdk-$mark.zip"
Get-Verified $spec.jdk.url $jdkZip $spec.jdk.sha256
$jdkRoot = Join-Path $Work "jdk-$mark"
if (-not (Test-Path (Join-Path $jdkRoot 'ok'))) {
    Write-Host 'JDK를 푸는 중'
    Reset-Folder $jdkRoot
    & $tar -xf $jdkZip -C $jdkRoot
    Assert-Ran 'JDK 풀기'
    New-Item -ItemType File (Join-Path $jdkRoot 'ok') | Out-Null
}
$bin = Join-Path (Get-ChildItem $jdkRoot -Directory | Select-Object -First 1).FullName 'bin'

# ── 드라이버 ──
$jars = @()
foreach ($db in $spec.drivers.PSObject.Properties) {
    foreach ($driver in $db.Value) {
        foreach ($file in $driver.files) {
            $name = Split-Path -Leaf $file.path
            $local = Join-Path $cache $name
            Get-Verified ($spec.maven + $file.path) $local $file.sha256
            $jars += [pscustomobject]@{ Db = $db.Name; Version = $driver.version; Name = $name; Local = $local }
        }
        # 네이티브 라이브러리가 따로 든 드라이버(SQLite)는 그 묶음도 받는다. 아래에서 이 PC의 것만 꺼낸다.
        if ($driver.native) {
            Get-Verified ($spec.maven + $driver.native.path) (Join-Path $cache (Split-Path -Leaf $driver.native.path)) $driver.native.sha256
        }
    }
}

# ── 중계 프로그램 ──
Write-Host '중계 프로그램을 컴파일하는 중'
$classes = Join-Path $Work 'classes'
Reset-Folder $classes
$sources = Get-ChildItem (Join-Path $here 'src') -Recurse -Filter *.java | ForEach-Object { $_.FullName }
& (Join-Path $bin 'javac.exe') -Xlint:all -Werror -encoding UTF-8 --release 21 -d $classes $sources
Assert-Ran '컴파일'
$inputDir = Join-Path $Work 'input'
Reset-Folder $inputDir
& (Join-Path $bin 'jar.exe') --create --file (Join-Path $inputDir 'cypher-db.jar') --main-class cypher.db.Main -C $classes .
Assert-Ran 'jar 만들기'

# ── 실행 환경과 실행 파일 ──
# 드라이버들이 쓰는 모듈(jdeps로 알아본 것)과 TLS·한글 문자셋에 필요한 모듈만 넣는다.
$modules = @(
    'java.base', 'java.sql', 'java.sql.rowset', 'java.naming', 'java.management', 'java.rmi', 'java.logging', 'java.xml',
    'java.security.jgss', 'java.security.sasl', 'jdk.security.jgss', 'jdk.security.auth', 'jdk.net',
    'jdk.crypto.ec', 'jdk.crypto.cryptoki', 'jdk.charsets', 'jdk.unsupported', 'jdk.naming.dns'
) -join ','
$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$image = Join-Path $Work 'image'
Reset-Folder $image
Write-Host '실행 환경을 만드는 중'
& (Join-Path $bin 'jpackage.exe') --type app-image --name cypher-db --dest $image `
    --input $inputDir --main-jar cypher-db.jar --main-class cypher.db.Main `
    --add-modules $modules `
    --jlink-options '--strip-native-commands --strip-debug --no-header-files --no-man-pages --compress zip-6' `
    --java-options '-Xms16m' --java-options '-Xmx768m' --java-options '-XX:+UseSerialGC' `
    --java-options '-Dfile.encoding=UTF-8' --java-options '-Djava.awt.headless=true' `
    --win-console --app-version $version --vendor 'Cypher' --description 'Cypher DB' `
    --icon (Join-Path $root 'crates\cypher-app\icons\icon.ico')
Assert-Ran 'jpackage'
$app = Join-Path $image 'cypher-db'

# ── 드라이버와 라이선스 ──
Add-Type -AssemblyName System.IO.Compression.FileSystem
$licenses = Join-Path $app 'licenses'
New-Item -ItemType Directory -Force $licenses | Out-Null
Copy-Item (Join-Path $here 'licenses\*') $licenses
$manifest = [ordered]@{}
foreach ($db in $spec.drivers.PSObject.Properties) {
    $list = @()
    foreach ($driver in $db.Value) {
        $folder = Join-Path $app (Join-Path 'drivers' (Join-Path $db.Name $driver.version))
        New-Item -ItemType Directory -Force $folder | Out-Null
        $files = @()
        foreach ($jar in ($jars | Where-Object { $_.Db -eq $db.Name -and $_.Version -eq $driver.version })) {
            Copy-Item $jar.Local (Join-Path $folder $jar.Name)
            $files += "$($db.Name)/$($driver.version)/$($jar.Name)"
            # jar 안에 든 라이선스 글을 꺼내 둔다.
            $zip = [IO.Compression.ZipFile]::OpenRead($jar.Local)
            try {
                foreach ($inside in @('LICENSE', 'META-INF/LICENSE', 'META-INF/license.txt', 'META-INF/maven/org.xerial/sqlite-jdbc/LICENSE')) {
                    $entry = $zip.GetEntry($inside)
                    if ($entry) {
                        $to = Join-Path $licenses ([IO.Path]::GetFileNameWithoutExtension($jar.Name) + '-LICENSE.txt')
                        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $to, $true)
                        break
                    }
                }
                # SQLite 드라이버의 바탕이 된 zentus sqlitejdbc의 라이선스
                $entry = $zip.GetEntry('META-INF/maven/org.xerial/sqlite-jdbc/LICENSE.zentus')
                if ($entry) {
                    $to = Join-Path $licenses ([IO.Path]::GetFileNameWithoutExtension($jar.Name) + '-LICENSE-zentus.txt')
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $to, $true)
                }
            } finally {
                $zip.Dispose()
            }
        }
        if ($driver.native) {
            # 드라이버가 켤 때마다 DLL을 임시 폴더에 풀지 않게 꺼내 둔다(Session.sqliteLibrary가 이 폴더를 알려 준다).
            $native = Join-Path $folder 'native'
            New-Item -ItemType Directory -Force $native | Out-Null
            $zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $cache (Split-Path -Leaf $driver.native.path)))
            try {
                $entry = $zip.GetEntry($driver.native.entry)
                if (-not $entry) { throw "$($driver.native.path) 안에 $($driver.native.entry) 이(가) 없습니다" }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $native (Split-Path -Leaf $driver.native.entry)), $true)
            } finally {
                $zip.Dispose()
            }
        }
        $list += [ordered]@{ version = $driver.version; note = $driver.note; class = $driver.class; files = $files }
    }
    $manifest[$db.Name] = $list
}
$text = $manifest | ConvertTo-Json -Depth 6
[IO.File]::WriteAllText((Join-Path $app 'drivers\drivers.json'), $text, (New-Object Text.UTF8Encoding($false)))
[IO.File]::WriteAllText((Join-Path $app 'VERSION'), "$version`n$($spec.jdk.release)`n", (New-Object Text.UTF8Encoding($false)))

# ── 확인: 띄워서 인사를 받아 본다 ──
$answer = '{"id":1,"op":"hello"}' | & (Join-Path $app 'cypher-db.exe')
Assert-Ran '중계 프로그램 실행'
if ("$answer" -notmatch '"ok":true') { throw "중계 프로그램이 답하지 않았습니다: $answer" }

# ── 놓기 ──
if (Test-Path $Out) {
    try {
        Remove-Item -Recurse -Force $Out
    } catch {
        throw "$Out 을 바꾸지 못했습니다. DB에 접속해 있는 Cypher를 먼저 끄세요. ($_)"
    }
}
New-Item -ItemType Directory -Force (Split-Path -Parent $Out) | Out-Null
Move-Item $app $Out
$size = [math]::Round(((Get-ChildItem $Out -Recurse -File | Measure-Object Length -Sum).Sum / 1MB), 1)
Write-Host "만들었습니다: $Out ($size MB) $answer"
