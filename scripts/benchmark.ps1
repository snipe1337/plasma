# reproducible benchmark script: plasma (windows powershell)
# made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat
param(
    [string]$PlasmaBin = ".\target\release\plasma.exe",
    [int]$Iterations = 30
)

$ErrorActionPreference = "Stop"
if (-not (Test-Path $PlasmaBin)) {
    throw "plasma release binary not found at $PlasmaBin. run: cargo build --release -p plasma-cli"
}

$tmpHome = Join-Path $env:TEMP "plasma-bench-$(Get-Random)"
$env:PLASMA_HOME = $tmpHome
New-Item -ItemType Directory -Force -Path $tmpHome | Out-Null

try {
    Write-Host "=== hardware ==="
    $os = Get-CimInstance Win32_OperatingSystem
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    Write-Host "os   : $($os.Caption) $($os.Version)"
    Write-Host "cpu  : $($cpu.Name) ($($cpu.NumberOfLogicalProcessors) logical cores)"
    Write-Host "ram  : $([math]::Round($os.TotalVisibleMemorySize / 1MB, 1)) GB"

    $sizeMb = [math]::Round((Get-Item $PlasmaBin).Length / 1MB, 2)
    Write-Host "`n=== binary ==="
    Write-Host "plasma binary size : $sizeMb MB"

    # cold daemon startup
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $PlasmaBin list | Out-Null
    $sw.Stop()
    Write-Host "cold daemon + list : $($sw.ElapsedMilliseconds) ms"

    # built-in warm IPC benchmark
    Write-Host "`n=== warm ipc benchmark ==="
    & $PlasmaBin benchmark --iterations $Iterations

    # warm CLI end-to-end latency (plasma ping)
    $times = @()
    for ($i = 0; $i -lt $Iterations; $i++) {
        $t = [System.Diagnostics.Stopwatch]::StartNew()
        & $PlasmaBin ping | Out-Null
        $t.Stop()
        $times += $t.Elapsed.TotalMilliseconds
    }
    $avg = ($times | Measure-Object -Average).Average
    $sorted = $times | Sort-Object
    $p95 = $sorted[[math]::Min([int]($sorted.Count * 0.95), $sorted.Count - 1)]
    Write-Host ("cli `plasma ping`   : avg {0:N2} ms  (p95 {1:N2} ms)" -f $avg, $p95)

    # daemon RSS via OS process table
    $pidFile = Join-Path $tmpHome "plasma.pid"
    if (Test-Path $pidFile) {
        $dpid = [int](Get-Content $pidFile).Trim()
        $proc = Get-Process -Id $dpid -ErrorAction SilentlyContinue
        if ($proc) {
            Write-Host ("daemon working set : {0:N2} MB (private: {1:N2} MB)" -f ($proc.WorkingSet64 / 1MB), ($proc.PrivateMemorySize64 / 1MB))
        }
    }

    & $PlasmaBin kill | Out-Null
} finally {
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force $tmpHome -ErrorAction SilentlyContinue
}
