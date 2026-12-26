# Fault injection on a completed paired run. Only the temporary copy changes.
param(
    [Parameter(Mandatory)][string]$HostLog,
    [Parameter(Mandatory)][string]$GuestLog,
    [switch]$SinglePass
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$check = Join-Path $PSScriptRoot 'verify-sync.ps1'
$argsForCheck = @{HostLog=$HostLog; RequirePair=$true; SinglePass=$SinglePass}
$baseline = & $check @argsForCheck -GuestLog $GuestLog
$lines = [IO.File]::ReadAllLines((Get-Item -LiteralPath $GuestLog).FullName)
$copy = [IO.Path]::GetTempFileName()
function Test-PrismarineMutation([string]$Event, [scriptblock]$Change, [string]$Expected) {
    for ($i=0; $i -lt $lines.Count; $i++) {
        $row = $lines[$i] | ConvertFrom-Json
        if ($row.event -ne $Event) { continue }
        if ($Event -eq 'network_tick' -and !$row.worlds.Count) { continue }
        & $Change $row
        $edited = $lines.Clone()
        $edited[$i] = ConvertTo-Json -InputObject $row -Depth 12 -Compress
        [IO.File]::WriteAllLines($copy, $edited)
        try { & $check @argsForCheck -GuestLog $copy | Out-Null }
        catch {
            if ($_.Exception.Message -notmatch $Expected) { throw }
            Write-Output "Rejected $Expected"
            return
        }
        throw "Verifier accepted a change to $Expected"
    }
    throw "No $Event to modify"
}
try {
    if ($baseline.LivePair) {
        Test-PrismarineMutation network_tick { param($r) $r.submitted = $r.submitted -bxor 1 } 'Wrong local delay'
        Test-PrismarineMutation network_tick { param($r) $r.submitted = 256 } 'Invalid local input'
    }
    Test-PrismarineMutation network_start { param($r) $r.seed[0]++ } 'setup seed'
    Test-PrismarineMutation network_start { param($r) $r.rules | Add-Member -NotePropertyName changed -NotePropertyValue 1 } 'setup rules'
    Test-PrismarineMutation network_tick { param($r) $r.worlds[0].rng[2]++ } 'frame [0-9]+ rng'
    Test-PrismarineMutation network_tick { param($r) $r.worlds[0].table = '0'*64 } 'frame [0-9]+ table'
    Test-PrismarineMutation network_tick { param($r) $r.worlds[0].wave.cursor[1]++ } 'frame [0-9]+ wave'
    Test-PrismarineMutation network_tick { param($r) $r.worlds[0].actors[0] = '1'*64 } 'frame [0-9]+ actors'
    Test-PrismarineMutation network_tick { param($r) $r.worlds = @() } 'Incomplete world confirmation'
    Test-PrismarineMutation network_tick { param($r) $r.depths[0]++ } 'Wrong peer 0 depths'
    Test-PrismarineMutation network_complete { param($r) $r.matched-- } 'Missing paired checksums'
    if ($null -ne $baseline.LaserFrames) {
        Test-PrismarineMutation network_tick { param($r) $r.worlds[0].laser_state[0] = '1'*64 } 'frame [0-9]+ laser_state'
    }
} finally {
    Remove-Item -LiteralPath $copy
}
