# Runs driftbar.exe the way a new user would, on a computer that has never seen it:
# an empty data folder, no settings, nothing installed. GitHub runs it for every change.
#
#   .\tests\clean-pc.ps1 -Exe .\target\release\driftbar.exe
#
# Quit Driftbar first. Your own settings are not touched.
param([Parameter(Mandatory)] [string] $Exe, [string] $Out = "$env:TEMP\driftbar-check")
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
if (Get-Process driftbar -ErrorAction SilentlyContinue) { throw 'Driftbar is running. Quit it first.' }

$failed = 0
function Check([string] $what, [bool] $ok) {
    if ($ok) { Write-Host "  ok      $what" } else { Write-Host "  FAILED  $what"; $script:failed++ }
}
function Wait-Until([int] $seconds, [scriptblock] $test) {
    $end = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $end) { if (& $test) { return $true }; Start-Sleep -Milliseconds 500 }
    return $false
}

$data = Join-Path $Out 'data'
$docs = Join-Path $env:USERPROFILE "driftbar-check-$PID"
$real = $env:LOCALAPPDATA
if (Test-Path $data) { Remove-Item $data -Recurse -Force }
New-Item -ItemType Directory -Force $data, $docs | Out-Null
$env:LOCALAPPDATA = $data
$mine = Join-Path $data 'Driftbar'
try {
    # Documents in several languages and formats, each with a word found nowhere else.
    $utf8 = New-Object Text.UTF8Encoding($false)
    [IO.File]::WriteAllText("$docs\plain.txt", 'plain text with zanzibarquartz inside', $utf8)
    [IO.File]::WriteAllText("$docs\page.html", '<p>a page with <b>velvetthunder</b></p>', $utf8)
    [IO.File]::WriteAllText("$docs\rich.rtf", '{\rtf1\ansi rich text with marblefalcon inside}', $utf8)
    [IO.File]::WriteAllText("$docs\$([char]0x41E)$([char]0x422)$([char]0x427).txt", "$([char]0x43E)$([char]0x442)$([char]0x447) copperlantern", $utf8)
    Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::Open("$docs\letter.docx", 'Create')
    $w = New-Object IO.StreamWriter($zip.CreateEntry('word/document.xml').Open())
    $w.Write('<w:document><w:body><w:p><w:r><w:t>a letter with ambercompass</w:t></w:r></w:p></w:body></w:document>')
    $w.Dispose(); $zip.Dispose()
    # A small PDF.
    $body = 'BT /F1 18 Tf 40 700 Td (a pdf with silverorchard) Tj ET'
    $objs = '<</Type/Catalog/Pages 2 0 R>>', '<</Type/Pages/Kids[3 0 R]/Count 1>>', '<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>', "<</Length $($body.Length)>>stream`n$body`nendstream", '<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>'
    $pdf = "%PDF-1.4`n"; $at = @()
    for ($i = 0; $i -lt 5; $i++) { $at += $pdf.Length; $pdf += "$($i + 1) 0 obj$($objs[$i])endobj`n" }
    $xref = $pdf.Length
    $pdf += "xref`n0 6`n0000000000 65535 f `n" + (($at | ForEach-Object { '{0:d10} 00000 n ' -f $_ }) -join "`n") + "`ntrailer<</Size 6/Root 1 0 R>>`nstartxref`n$xref`n%%EOF"
    [IO.File]::WriteAllText("$docs\paper.pdf", $pdf, [Text.Encoding]::ASCII)

    Write-Host 'Starting for the first time'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process $Exe -PassThru
    Check 'it runs' (Wait-Until 10 { (Test-Path "$mine\settings.txt") -and -not $p.HasExited })
    Check 'your own files can be found within half a minute' (Wait-Until 30 { Test-Path "$mine\index.bin" })
    if (-not (Test-Path "$mine\index.bin")) { throw 'No index, so nothing else can be checked.' }
    Write-Host "          after $([int]$clock.Elapsed.TotalSeconds) s"
    $names = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes("$mine\index.bin"))
    Check 'the new documents are in it' ($names.Contains('letter.docx') -and $names.Contains("$([char]0x41E)$([char]0x422)$([char]0x427).txt"))

    $script:text = ''
    # Windows' own readers for these two are missing from Windows Server, where GitHub runs this.
    $optional = @(); if ((Get-CimInstance Win32_OperatingSystem).ProductType -ne 1) { $optional = 'RTF', 'PDF' }
    $words = [ordered]@{ text = 'zanzibarquartz'; HTML = 'velvetthunder'; Word = 'ambercompass'; 'a Russian name' = 'copperlantern'; RTF = 'marblefalcon'; PDF = 'silverorchard' }
    $null = Wait-Until 150 {
        $f = Get-ChildItem "$mine\text-*.bin" -ErrorAction SilentlyContinue | Sort-Object Name | Select-Object -Last 1
        if (-not $f) { return $false }
        try {
            $s = [IO.File]::Open($f.FullName, 'Open', 'Read', 'ReadWrite,Delete'); $b = New-Object byte[] $s.Length
            $n = 0; while ($n -lt $b.Length) { $r = $s.Read($b, $n, $b.Length - $n); if ($r -eq 0) { break }; $n += $r }
            $s.Dispose(); $script:text = [Text.Encoding]::UTF8.GetString($b)
        } catch { return $false }
        -not ($words.Keys | Where-Object { $_ -notin $optional -and -not $script:text.Contains($words[$_]) })
    }
    Write-Host "          contents read after $([int]$clock.Elapsed.TotalSeconds) s"
    foreach ($k in $words.Keys) {
        $ok = $script:text.Contains($words[$k])
        if (-not $ok -and $k -in $optional) { Write-Host "  skipped words inside ${k}: not on Windows Server"; continue }
        Check "words inside $k are found" $ok
    }
    # The full index holds the drive itself as a folder: its length, 3, then its name.
    $drive = "$([char]3)`0`0`0$env:SystemDrive\"
    $whole = Wait-Until 240 { try { [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes("$mine\index.bin")).Contains($drive) } catch { $false } }
    Check 'the whole computer is indexed' $whole
    Write-Host "          after $([int]((Get-Item "$mine\index.bin").LastWriteTime - $p.StartTime).TotalSeconds) s, $([int]((Get-Item "$mine\index.bin").Length / 1KB)) KB"
    Check 'it is still running' (-not $p.HasExited)
    $p.Refresh(); Write-Host "          $([int]($p.WorkingSet64 / 1MB)) MB of memory"

    & $Exe --quit
    Check 'it quits when asked' ($p.WaitForExit(10000))
    Start-Sleep 1
    Check 'the taskbar was put back' (-not (Test-Path "$mine\taskbar.txt"))

    Write-Host 'Painting every panel'
    $r = Start-Process $Exe -ArgumentList '--render', "`"$Out\pictures`"" -PassThru
    Check 'it finishes' ($r.WaitForExit(240000))
    Check 'all pictures are there' ((Get-ChildItem "$Out\pictures\*.bmp" -ErrorAction SilentlyContinue).Count -ge 18)
    Check 'nothing crashed' (-not (Test-Path "$mine\crash.txt"))
    if (Test-Path "$mine\crash.txt") { Get-Content "$mine\crash.txt" }
} finally {
    if ($p -and -not $p.HasExited) { & $Exe --quit; if (-not $p.WaitForExit(10000)) { $p.Kill() } }
    $env:LOCALAPPDATA = $real
    Remove-Item $docs -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failed) { Write-Host "$failed checks failed"; exit 1 }
Write-Host 'Everything works.'
