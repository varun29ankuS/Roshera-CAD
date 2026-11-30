<#
.SYNOPSIS
  Start (or stop, or check) Roshera's ontology sidecar: omnigraph-server
  serving the ontology graph api-server reads (/api/ontology/*).

.DESCRIPTION
  The cluster root (where the applied Omnigraph cluster lives):
  - PILOTS (the default): a local folder, -ClusterRoot /
    $env:ROSHERA_ONTOLOGY_ROOT (a path or file:/// URI), default
    %LOCALAPPDATA%\Roshera\ontology\cluster. Omnigraph 0.16.0 / 0.16.1-edge
    turn a local Windows root into the invalid `file://\\?\C:\...` and refuse
    it; pilots run Roshera's PATCHED omnigraph-server (the Windows file-path
    fix, an upstream PR), named by ROSHERA_OMNIGRAPH_BIN. Nothing here needs
    an S3 store.
  - DEVELOPMENT ONLY (-LocalS3): s3://<bucket>/<prefix> on a local RustFS
    started here, so the stock binaries run on Windows (steps 1-2 below).
  - Or any s3:// root given as -ClusterRoot, with your own AWS_* variables.

  Start (the default action):
  1. (-LocalS3 only) Local S3. Starts RustFS on 127.0.0.1:<S3Port> unless it already answers.
     Its data lives OUTSIDE the repo (%LOCALAPPDATA%\Roshera\s3\data). Its
     credentials come from ROSHERA_S3_ACCESS_KEY / ROSHERA_S3_SECRET_KEY, else
     from files this script generates once under
     %LOCALAPPDATA%\Roshera\s3\credentials (random, never printed). RustFS
     reads them from those files or from its environment, never from its
     command line (which other processes can read).
  2. (-LocalS3 only) The bucket. Creates <bucket> when it does not exist
     (S3 HEAD, then PUT, signed with AWS Signature V4 here: no AWS CLI).
  3. The cluster. `omnigraph cluster apply --target <root>`
     from roshera-backend/api-server/ontology (cluster.yaml: graph `roshera`,
     schema roshera.pg, stored queries, its own Cedar policy). Idempotent: a
     converged apply changes nothing. An admission lock left behind is
     released by its exact id.
  4. The seed, through the served graph on either root (Omnigraph's data
     commands refuse an inline s3:// root, and a served load needs no direct
     writer lock on a local one): the server is started with the reader's token AND a
     one-shot loader token held only in this script's memory, seed.jsonl is
     posted to /graphs/roshera/load (mode overwrite: the served graph is
     exactly the committed seed, every type in it replaced), then the server
     is stopped cleanly. Skipped when the seed and the root are unchanged
     since the last load (%LOCALAPPDATA%\Roshera\ontology\seed.loaded);
     -Reseed forces it.
  5. The server. omnigraph-server on 127.0.0.1:<Port> with ONE bearer token,
     for the actor api-server reads as (act-roshera-api), written to
     %LOCALAPPDATA%\Roshera\ontology\api-server.token where api-server finds
     it. Nothing served can write: the graph policy grants that actor read
     and invoke_query only, and no token maps to the loader then.
  6. Health. /readyz ready, then one stored query answering rows.

  -Stop stops the server and RustFS this script started: a console Ctrl-C
  first (a clean shutdown releases the cluster lock, so the next start is
  immediate), then a forced stop if either is still running after 20 s (an
  uncertain exit holds the S3 lease, and the next server start waits it out,
  about 45 s).

  No branches: they fail on Windows local storage (11-24 trial).

.PARAMETER ClusterRoot  The cluster root (see above); ignored with -LocalS3.
.PARAMETER LocalS3   Development only: the cluster on a local RustFS (s3://).
.PARAMETER Port      omnigraph-server port (default $env:ROSHERA_OMNIGRAPH_PORT or 8790).
.PARAMETER S3Port    RustFS port (default $env:ROSHERA_S3_PORT or 9790).
.PARAMETER Bucket    S3 bucket (default $env:ROSHERA_ONTOLOGY_BUCKET or roshera-ontology).
.PARAMETER Prefix    Cluster root inside the bucket (default `cluster`).
.PARAMETER Reseed    Load the seed even when it is unchanged.
.PARAMETER Stop      Stop the server and RustFS this script started.
.PARAMETER Status    Report whether it is serving (and, with -LocalS3, RustFS).

  Run it from a console, or call it with `&`. A caller that pipes or
  captures its output (`... | Tee-Object`, a child powershell whose stdout
  is a pipe) waits until the sidecar stops: the servers it starts inherit
  that pipe.

  Binaries: ROSHERA_OMNIGRAPH_BIN (default
  %USERPROFILE%\omnigraph-trial\bin\omnigraph-server.exe; omnigraph.exe beside
  it) and ROSHERA_RUSTFS_BIN (default %LOCALAPPDATA%\Roshera\bin\rustfs.exe).

.EXAMPLE
  powershell -File roshera-backend/scripts/ontology.ps1
  powershell -File roshera-backend/scripts/ontology.ps1 -LocalS3      # development
  powershell -File roshera-backend/scripts/ontology.ps1 -Status
  powershell -File roshera-backend/scripts/ontology.ps1 -Stop
#>
param(
    [string]$ClusterRoot = $env:ROSHERA_ONTOLOGY_ROOT,
    [switch]$LocalS3,
    [int]$Port = 0,
    [int]$S3Port = 0,
    [string]$Bucket = $env:ROSHERA_ONTOLOGY_BUCKET,
    [string]$Prefix = 'cluster',
    [switch]$Reseed,
    [switch]$Stop,
    [switch]$Status
)

$ErrorActionPreference = 'Stop'

$Repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$Config = Join-Path $Repo 'roshera-backend\api-server\ontology'
$Seed = Join-Path $Config 'seed.jsonl'
$Roshera = Join-Path $env:LOCALAPPDATA 'Roshera'
$State = Join-Path $Roshera 'ontology'
$TokenFile = Join-Path $State 'api-server.token'
$PidFile = Join-Path $State 'server.pid'
$ServerLog = Join-Path $State 'server.log'
$SeedMark = Join-Path $State 'seed.loaded'
$S3Root = Join-Path $Roshera 's3'
$S3Data = Join-Path $S3Root 'data'
$S3Creds = Join-Path $S3Root 'credentials'
$S3PidFile = Join-Path $S3Root 'rustfs.pid'
$S3Log = Join-Path $S3Root 'rustfs.log'
$Graph = 'roshera'
$Loader = 'act-roshera-seed'
$Reader = 'act-roshera-api'
$Region = 'us-east-1'

if ($Port -eq 0) { $Port = if ($env:ROSHERA_OMNIGRAPH_PORT) { [int]$env:ROSHERA_OMNIGRAPH_PORT } else { 8790 } }
if ($S3Port -eq 0) { $S3Port = if ($env:ROSHERA_S3_PORT) { [int]$env:ROSHERA_S3_PORT } else { 9790 } }
if (-not $Bucket) { $Bucket = 'roshera-ontology' }
$Url = "http://127.0.0.1:$Port"
$S3Host = "127.0.0.1:$S3Port"
$S3Url = "http://$S3Host"
if ($LocalS3) {
    $RootUri = "s3://$Bucket/$Prefix"
} elseif ($ClusterRoot -match '^(s3|az)://') {
    $RootUri = $ClusterRoot
} else {
    if (-not $ClusterRoot) { $ClusterRoot = Join-Path $State 'cluster' }
    $localRoot = if ($ClusterRoot -match '^file://') { ([Uri]$ClusterRoot).LocalPath } else { $ClusterRoot }
    New-Item -ItemType Directory -Force $localRoot | Out-Null
    $RootUri = ([Uri]::new((Resolve-Path $localRoot).Path)).AbsoluteUri
}

$ServerBin = if ($env:ROSHERA_OMNIGRAPH_BIN) { $env:ROSHERA_OMNIGRAPH_BIN } else { Join-Path $env:USERPROFILE 'omnigraph-trial\bin\omnigraph-server.exe' }
$CliBin = Join-Path (Split-Path -Parent $ServerBin) 'omnigraph.exe'
$RustfsBin = if ($env:ROSHERA_RUSTFS_BIN) { $env:ROSHERA_RUSTFS_BIN } else { Join-Path $Roshera 'bin\rustfs.exe' }

function Fail([string]$why) { Write-Host "ontology: $why" -ForegroundColor Red; exit 1 }
function Say([string]$what) { Write-Host "ontology: $what" }

function Test-Ready {
    try {
        $r = Invoke-WebRequest -UseBasicParsing -Uri "$Url/readyz" -TimeoutSec 3
        return ($r.StatusCode -eq 200) -and (($r.Content | ConvertFrom-Json).ready -eq $true)
    } catch { return $false }
}

function Test-S3 {
    try { return (Invoke-WebRequest -UseBasicParsing -Uri "$S3Url/health" -TimeoutSec 3).StatusCode -eq 200 } catch { return $false }
}

function New-Secret([int]$Bytes) {
    $b = New-Object byte[] $Bytes
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
    return (($b | ForEach-Object { $_.ToString('x2') }) -join '')
}

function Write-Private([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText($Path, $Text, (New-Object Text.UTF8Encoding($false)))
}

# A clean stop: a console Ctrl-C (sent from a separate process, which attaches
# to the target's console so this one is not interrupted), then a forced stop
# after 20 s. A clean exit releases omnigraph-server's cluster lock.
function Stop-Clean([int]$TargetPid, [string]$Name) {
    $proc = Get-Process -Id $TargetPid -ErrorAction SilentlyContinue
    if (-not $proc) { return }
    $ctrlC = @'
param([int]$TargetPid)
Add-Type -Namespace RosheraOntology -Name Console -MemberDefinition @"
[DllImport("kernel32.dll", SetLastError=true)] public static extern bool AttachConsole(uint p);
[DllImport("kernel32.dll", SetLastError=true)] public static extern bool FreeConsole();
[DllImport("kernel32.dll", SetLastError=true)] public static extern bool SetConsoleCtrlHandler(System.IntPtr h, bool add);
[DllImport("kernel32.dll", SetLastError=true)] public static extern bool GenerateConsoleCtrlEvent(uint e, uint g);
"@
[void][RosheraOntology.Console]::FreeConsole()
if (-not [RosheraOntology.Console]::AttachConsole([uint32]$TargetPid)) { exit 2 }
[void][RosheraOntology.Console]::SetConsoleCtrlHandler([IntPtr]::Zero, $true)
$sent = [RosheraOntology.Console]::GenerateConsoleCtrlEvent(0, 0)
Start-Sleep -Milliseconds 200
[void][RosheraOntology.Console]::FreeConsole()
if ($sent) { exit 0 } else { exit 3 }
'@
    $helper = Join-Path $State 'ctrl-c.ps1'
    Write-Private $helper $ctrlC
    $ErrorActionPreference = 'Continue'
    & powershell -NoProfile -ExecutionPolicy Bypass -File $helper -TargetPid $TargetPid | Out-Null
    if (-not $proc.WaitForExit(20000)) {
        Stop-Process -Id $TargetPid -Force -ErrorAction SilentlyContinue
        Say "$Name (pid $TargetPid) did not stop on Ctrl-C within 20 s; stopped it forcibly"
    } else {
        Say "stopped $Name (pid $TargetPid)"
    }
}

function Stop-Recorded([string]$File, [string]$Name) {
    if (-not (Test-Path $File)) { Say "no $Name started by this script is recorded"; return }
    $p = [int](Get-Content $File -Raw).Trim()
    Stop-Clean $p $Name
    Remove-Item $File -ErrorAction SilentlyContinue
}

function Invoke-Og([string[]]$OgArgs) {
    # The CLI prints its resolved target on stderr and machine output on
    # stdout. Windows PowerShell 5.1 turns a native program's redirected stderr
    # line into an error record, which 'Stop' would make fatal: the exit code
    # decides here, not stderr.
    $ErrorActionPreference = 'Continue'
    $out = & $CliBin @OgArgs 2>$null
    return @{ code = $LASTEXITCODE; text = ($out | Out-String) }
}

# ── S3 credentials and requests ──────────────────────────────────────────
function Get-S3Credentials {
    if ($env:ROSHERA_S3_ACCESS_KEY -and $env:ROSHERA_S3_SECRET_KEY) {
        return @{ access = $env:ROSHERA_S3_ACCESS_KEY.Trim(); secret = $env:ROSHERA_S3_SECRET_KEY.Trim(); files = $false }
    }
    New-Item -ItemType Directory -Force $S3Creds | Out-Null
    $a = Join-Path $S3Creds 'access-key'
    $s = Join-Path $S3Creds 'secret-key'
    if (-not (Test-Path $a)) { Write-Private $a ('roshera' + (New-Secret 6)) }
    if (-not (Test-Path $s)) { Write-Private $s (New-Secret 24) }
    return @{ access = ([IO.File]::ReadAllText($a)).Trim(); secret = ([IO.File]::ReadAllText($s)).Trim(); files = $true }
}

function Get-Sha256Hex([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    return (($sha.ComputeHash($Bytes) | ForEach-Object { $_.ToString('x2') }) -join '')
}

function Get-HmacSha256([byte[]]$Key, [string]$Message) {
    $h = New-Object Security.Cryptography.HMACSHA256 (, $Key)
    return $h.ComputeHash([Text.Encoding]::UTF8.GetBytes($Message))
}

# One path-style S3 request on the bucket, signed with AWS Signature V4.
# Returns the HTTP status (404 for a missing bucket).
function Invoke-S3Bucket([string]$Method, $Creds) {
    $now = [DateTime]::UtcNow
    $amzDate = $now.ToString('yyyyMMddTHHmmssZ')
    $day = $now.ToString('yyyyMMdd')
    $payload = Get-Sha256Hex ([byte[]]@())
    $signedHeaders = 'host;x-amz-content-sha256;x-amz-date'
    $canonical = "$Method`n/$Bucket`n`nhost:$S3Host`nx-amz-content-sha256:$payload`nx-amz-date:$amzDate`n`n$signedHeaders`n$payload"
    $scope = "$day/$Region/s3/aws4_request"
    $toSign = "AWS4-HMAC-SHA256`n$amzDate`n$scope`n" + (Get-Sha256Hex ([Text.Encoding]::UTF8.GetBytes($canonical)))
    $k = Get-HmacSha256 ([Text.Encoding]::UTF8.GetBytes('AWS4' + $Creds.secret)) $day
    $k = Get-HmacSha256 $k $Region
    $k = Get-HmacSha256 $k 's3'
    $k = Get-HmacSha256 $k 'aws4_request'
    $signature = ((Get-HmacSha256 $k $toSign) | ForEach-Object { $_.ToString('x2') }) -join ''
    $headers = @{
        'Authorization' = "AWS4-HMAC-SHA256 Credential=$($Creds.access)/$scope, SignedHeaders=$signedHeaders, Signature=$signature"
        'x-amz-date' = $amzDate
        'x-amz-content-sha256' = $payload
    }
    try {
        return [int](Invoke-WebRequest -UseBasicParsing -Method $Method -Uri "$S3Url/$Bucket" -Headers $headers -TimeoutSec 10).StatusCode
    } catch {
        $resp = $_.Exception.Response
        if ($null -eq $resp) { throw }
        return [int]$resp.StatusCode
    }
}

# ── Stop / Status ────────────────────────────────────────────────────────
New-Item -ItemType Directory -Force $State | Out-Null
# An operator home of our own: the user's ~/.omnigraph is never touched.
$env:OMNIGRAPH_HOME = Join-Path $State 'omnigraph-home'
New-Item -ItemType Directory -Force $env:OMNIGRAPH_HOME | Out-Null

if ($Stop) {
    Stop-Recorded $PidFile 'omnigraph-server'
    Stop-Recorded $S3PidFile 'RustFS'
    exit 0
}
if ($Status) {
    $og = Test-Ready
    $s3 = $true
    if ($LocalS3 -or (Test-Path $S3PidFile)) {
        $s3 = Test-S3
        Say ("local S3 (RustFS) at {0}: {1}" -f $S3Url, $(if ($s3) { 'serving' } else { 'not serving' }))
    }
    Say ("omnigraph-server at {0}: {1}" -f $Url, $(if ($og) { 'serving' } else { 'not serving' }))
    if ($s3 -and $og) { exit 0 } else { exit 1 }
}

foreach ($b in @($ServerBin, $CliBin)) { if (-not (Test-Path $b)) { Fail "binary not found: $b (set ROSHERA_OMNIGRAPH_BIN)" } }
if (-not (Test-Path $Seed)) { Fail "seed not found: $Seed" }

# ── 1-2. Local S3 and its bucket: development only (-LocalS3) ────────────
if ($LocalS3) {
$creds = Get-S3Credentials
if (Test-S3) {
    Say "local S3 already serving at $S3Url"
} else {
    if (-not (Test-Path $RustfsBin)) { Fail "RustFS not found: $RustfsBin (set ROSHERA_RUSTFS_BIN)" }
    New-Item -ItemType Directory -Force $S3Data | Out-Null
    # RustFS splits its volume list on spaces, so the data folder is given by
    # its 8.3 short path (a profile folder can hold a space).
    $volume = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($S3Data).ShortPath
    if ($volume -match '\s') { Fail "the S3 data folder has no space-free path: $S3Data" }
    $env:RUSTFS_VOLUMES = $volume
    $env:RUSTFS_ADDRESS = $S3Host
    if ($creds.files) {
        $env:RUSTFS_ACCESS_KEY_FILE = Join-Path $S3Creds 'access-key'
        $env:RUSTFS_SECRET_KEY_FILE = Join-Path $S3Creds 'secret-key'
    } else {
        $env:RUSTFS_ACCESS_KEY = $creds.access
        $env:RUSTFS_SECRET_KEY = $creds.secret
    }
    $s3proc = Start-Process -FilePath $RustfsBin -ArgumentList 'server' -WorkingDirectory $S3Root `
        -RedirectStandardOutput $S3Log -RedirectStandardError "$S3Log.err" -PassThru -WindowStyle Hidden
    foreach ($v in 'RUSTFS_VOLUMES', 'RUSTFS_ADDRESS', 'RUSTFS_ACCESS_KEY_FILE', 'RUSTFS_SECRET_KEY_FILE', 'RUSTFS_ACCESS_KEY', 'RUSTFS_SECRET_KEY') {
        Remove-Item "Env:\$v" -ErrorAction SilentlyContinue
    }
    Write-Private $S3PidFile "$($s3proc.Id)"
    $deadline = (Get-Date).AddSeconds(30)
    while (-not (Test-S3)) {
        if ($s3proc.HasExited) { Fail "RustFS exited; see $S3Log.err" }
        if ((Get-Date) -gt $deadline) { Fail "RustFS did not answer at $S3Url; see $S3Log" }
        Start-Sleep -Milliseconds 300
    }
    Say "local S3 (RustFS) serving at $S3Url (pid $($s3proc.Id)), data in $S3Data"
}

# ── 2. The bucket ────────────────────────────────────────────────────────
$head = Invoke-S3Bucket 'HEAD' $creds
if ($head -eq 404) {
    $put = Invoke-S3Bucket 'PUT' $creds
    if ($put -ne 200) { Fail "bucket $Bucket could not be created (HTTP $put)" }
    Say "created bucket $Bucket"
} elseif ($head -ne 200) {
    Fail "bucket $Bucket could not be read (HTTP $head): are the S3 credentials the ones RustFS was started with?"
}

# The Omnigraph CLI and server reach the store through the standard AWS
# variables, set for this process and its children only.
$env:AWS_ACCESS_KEY_ID = $creds.access
$env:AWS_SECRET_ACCESS_KEY = $creds.secret
$env:AWS_REGION = $Region
$env:AWS_ENDPOINT_URL = $S3Url
$env:AWS_ALLOW_HTTP = 'true'
$env:AWS_VIRTUAL_HOSTED_STYLE_REQUEST = 'false'
$env:AWS_EC2_METADATA_DISABLED = 'true'
}

function Start-Og([hashtable]$Tokens) {
    $env:OMNIGRAPH_SERVER_BEARER_TOKENS_JSON = ($Tokens | ConvertTo-Json -Compress)
    $proc = Start-Process -FilePath $ServerBin -ArgumentList @('--cluster', $RootUri, '--bind', "127.0.0.1:$Port") `
        -WorkingDirectory $State -RedirectStandardOutput $ServerLog -RedirectStandardError "$ServerLog.err" -PassThru -WindowStyle Hidden
    Remove-Item Env:\OMNIGRAPH_SERVER_BEARER_TOKENS_JSON
    Write-Private $PidFile "$($proc.Id)"
    # A server that last exited uncertainly holds the S3 lease: the next one
    # waits it out (about 45 s).
    $deadline = (Get-Date).AddSeconds(120)
    while (-not (Test-Ready)) {
        if ($proc.HasExited) { Fail "omnigraph-server exited; see $ServerLog.err" }
        if ((Get-Date) -gt $deadline) { Fail "omnigraph-server did not become ready at $Url; see $ServerLog" }
        Start-Sleep -Milliseconds 300
    }
    return $proc
}

if (Test-Ready) {
    if (-not $Reseed) { Say "already serving at $Url"; exit 0 }
    Stop-Recorded $PidFile 'omnigraph-server'
}

# ── 3. The cluster ───────────────────────────────────────────────────────
Say "cluster root $RootUri"
$apply = Invoke-Og @('cluster', 'apply', '--target', $RootUri, '--config', $Config, '--as', $Loader, '--json')
if ($apply.code -ne 0) {
    if ($apply.text -match 'invalid file uri' -or $apply.text -match 'state_read_error') {
        Fail ("this omnigraph cannot apply a local Windows root (the stock 0.16.x builds " +
              "'file://\\?\...'). Pilots: set ROSHERA_OMNIGRAPH_BIN to Roshera's patched " +
              "omnigraph-server. Development: -LocalS3.`n$($apply.text)")
    }
    Fail "cluster apply refused:`n$($apply.text)"
}
$st = Invoke-Og @('cluster', 'status', '--target', $RootUri, '--json')
$lock = [regex]::Match($st.text, '"lock_id"\s*:\s*"([^"]+)"')
if ($lock.Success) {
    # Only this script writes the root directly, and it runs one apply at a
    # time with the server stopped: a lock still held is a finished writer's.
    $unlock = Invoke-Og @('cluster', 'force-unlock', $lock.Groups[1].Value, '--target', $RootUri)
    if ($unlock.code -ne 0) { Fail "could not release lock $($lock.Groups[1].Value):`n$($unlock.text)" }
}

# ── 4. The seed, through the served graph ────────────────────────────────
if (-not (Test-Path $TokenFile)) { Write-Private $TokenFile (New-Secret 32) }
$token = ([IO.File]::ReadAllText($TokenFile)).Trim()
$seedText = [IO.File]::ReadAllText($Seed, [Text.Encoding]::UTF8)
# (PowerShell names are case-insensitive: this is not $SeedMark, the file.)
$seedDigest = "$RootUri|" + (Get-Sha256Hex ([Text.Encoding]::UTF8.GetBytes($seedText)))
$loaded = if (Test-Path $SeedMark) { ([IO.File]::ReadAllText($SeedMark)).Trim() } else { '' }
if ($Reseed -or $loaded -ne $seedDigest) {
    $loaderToken = New-Secret 32
    $proc = Start-Og @{ $Reader = $token; $Loader = $loaderToken }
    $body = @{ data = $seedText; mode = 'overwrite'; branch = 'main' } | ConvertTo-Json -Compress
    try {
        $r = Invoke-WebRequest -UseBasicParsing -Method Post -Uri "$Url/graphs/$Graph/load" `
            -Headers @{ 'Omnigraph-Http-Api' = '0.14'; 'Authorization' = "Bearer $loaderToken" } `
            -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($body)) -TimeoutSec 300
        $result = [Text.Encoding]::UTF8.GetString($r.RawContentStream.ToArray()) | ConvertFrom-Json
    } catch {
        $why = $_.ErrorDetails.Message
        Stop-Clean $proc.Id 'omnigraph-server'
        Remove-Item $PidFile -ErrorAction SilentlyContinue
        Fail "seed load refused: $($_.Exception.Message) $why"
    }
    $loaderToken = $null
    # Restart without the loader: nothing served can write.
    Stop-Clean $proc.Id 'omnigraph-server (seed loader)'
    Remove-Item $PidFile -ErrorAction SilentlyContinue
    Write-Private $SeedMark $seedDigest
    Say "seed loaded: $($result.total_entities) entities (mode overwrite)"
}

# ── 5. The server, reader only ───────────────────────────────────────────
$proc = Start-Og @{ $Reader = $token }

# ── 6. Health: ready, then one stored query answers rows ─────────────────
$probe = Invoke-WebRequest -UseBasicParsing -Method Post -Uri "$Url/graphs/$Graph/queries/senses" `
    -Headers @{ 'Omnigraph-Http-Api' = '0.14'; 'Authorization' = "Bearer $token" } `
    -ContentType 'application/json' -Body '{"params":{"word":"export"}}' -TimeoutSec 10
$rows = ($probe.Content | ConvertFrom-Json).rows
if (-not $rows -or $rows.Count -lt 1) { Fail "the stored-query probe answered no rows: $($probe.Content)" }
Say "serving graph '$Graph' at $Url (pid $($proc.Id)) from $RootUri; probe 'export' has $($rows.Count) sense(s)."
Say "api-server reads it with ROSHERA_OMNIGRAPH_URL=$Url and the token in $TokenFile"
