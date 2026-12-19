# plasma windows installer
# made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat
$ErrorActionPreference = "Stop"

$Repo = "snipe1337/plasma"
$Target = "x86_64-pc-windows-msvc"
$ZipName = "plasma-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/latest/download"
$InstallDir = if ($env:PLASMA_INSTALL_DIR) { $env:PLASMA_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "plasma\bin" }

$Tmp = Join-Path $env:TEMP "plasma-install-$(Get-Random)"
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

try {
    $ZipPath = Join-Path $Tmp $ZipName
    $ShaPath = Join-Path $Tmp "$ZipName.sha256"

    Write-Host "downloading $BaseUrl/$ZipName..."
    Invoke-WebRequest -Uri "$BaseUrl/$ZipName" -OutFile $ZipPath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/$ZipName.sha256" -OutFile $ShaPath -UseBasicParsing

    $Expected = ((Get-Content $ShaPath -Raw).Trim() -split '\s+')[0].ToLower()
    $Actual = (Get-FileHash $ZipPath -Algorithm SHA256).Hash.ToLower()
    if ($Expected -ne $Actual) {
        throw "sha256 mismatch: expected $Expected, got $Actual"
    }

    Expand-Archive -Path $ZipPath -DestinationPath (Join-Path $Tmp "extract") -Force
    Copy-Item (Join-Path $Tmp "extract\plasma.exe") (Join-Path $InstallDir "plasma.exe") -Force

    # add install dir to user PATH if missing
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $UserPath) { $UserPath = "" }
    $Parts = $UserPath -split ';' | Where-Object { $_ -ne "" }
    if ($Parts -notcontains $InstallDir) {
        $NewPath = (($Parts + $InstallDir) -join ';')
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        $env:Path = "$InstallDir;$env:Path"
        Write-Host "added $InstallDir to user PATH (restart your terminal to use plasma everywhere)"
    }

    Write-Host "installed plasma to $InstallDir\plasma.exe"
} finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
