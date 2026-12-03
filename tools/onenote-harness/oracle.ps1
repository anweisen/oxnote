# Opens a local notebook folder in desktop OneNote (COM), dumps the hierarchy and every page as XML into $Dump,
# then closes the notebook. Called by OneNoteOracle.cs; kept in PowerShell because OneNote's type library is
# registered for Win32 only, which breaks late binding with out parameters from 64-bit .NET.
param(
  [Parameter(Mandatory)] [string] $Notebook,
  [Parameter(Mandatory)] [string] $Dump,
  [int] $TimeoutSec = 30
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path (Join-Path $Dump 'pages') | Out-Null
$errors = Join-Path $Dump 'errors.txt'
$notes = Join-Path $Dump 'notes.txt'
Set-Content -Path $errors -Value @() -Encoding UTF8
Set-Content -Path $notes -Value @() -Encoding UTF8

function Write-Utf8($path, $text) { [IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding $false)) }

$on = New-Object -ComObject OneNote.Application
$id = ''
$step = 'OpenHierarchy'
try {
  $on.OpenHierarchy($Notebook, '', [ref]$id, 0)
  $files = @(Get-ChildItem -LiteralPath $Notebook -Recurse -File | Where-Object { $_.Extension -eq '.one' -and $_.FullName -notmatch 'OneNote_RecycleBin' }).Count
  $step = 'GetHierarchy'
  $xml = ''
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($true) {
    $on.GetHierarchy($id, 4, [ref]$xml, 2)
    $seen = ([regex]::Matches($xml, '<one:Section ') | Where-Object { $_ }).Count
    $partial = ([regex]::Matches($xml, 'areAllPagesAvailable="false"')).Count
    if (($seen -ge $files -and $partial -eq 0) -or $sw.Elapsed.TotalSeconds -gt $TimeoutSec) {
      if ($seen -lt $files) { Add-Content -Path $notes -Value "only $seen of $files sections loaded after ${TimeoutSec}s" -Encoding UTF8 }
      if ($partial -gt 0) { Add-Content -Path $notes -Value "$partial sections still loading pages after ${TimeoutSec}s" -Encoding UTF8 }
      break
    }
    Start-Sleep -Milliseconds 500
  }
  Write-Utf8 (Join-Path $Dump 'hierarchy.xml') $xml
  $step = 'GetPageContent'
  $ids = [regex]::Matches($xml, '<one:Page [^>]*?ID="([^"]+)"') | ForEach-Object { $_.Groups[1].Value }
  foreach ($pageId in $ids) {
    $page = ''
    try {
      $on.GetPageContent($pageId, [ref]$page, 0, 2)
      $name = ($pageId -replace '[{}]', '') -replace '[^0-9A-Za-z-]', '_'
      Write-Utf8 (Join-Path $Dump "pages\$name.xml") $page
    } catch {
      Add-Content -Path $errors -Value "GetPageContent ${pageId}: 0x$($_.Exception.HResult.ToString('X8')) $($_.Exception.Message)" -Encoding UTF8
    }
  }
  $step = 'SyncHierarchy'
  try { $on.SyncHierarchy($id) } catch { Add-Content -Path $notes -Value "SyncHierarchy: $($_.Exception.Message)" -Encoding UTF8 }
} catch {
  Add-Content -Path $errors -Value "${step}: 0x$($_.Exception.HResult.ToString('X8')) $($_.Exception.Message)" -Encoding UTF8
} finally {
  if ($id) {
    try { $on.CloseNotebook($id, $true) } catch { Add-Content -Path $errors -Value "CloseNotebook: $($_.Exception.Message)" -Encoding UTF8 }
  }
  [Runtime.InteropServices.Marshal]::FinalReleaseComObject($on) | Out-Null
}
