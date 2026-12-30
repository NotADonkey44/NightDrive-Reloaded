# Test just the byte copy, without running the launcher or removing either file.
param([Parameter(Mandatory)][string]$TestRoot)
$ErrorActionPreference = 'Stop'
$tokens = $errors = $null
$tree = [Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot 'launch-tail.ps1'), [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw $errors[0] }
$join = $tree.Find({ param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Join-PlayLog'
}, $true)
if (!$join) { throw 'Missing Join-PlayLog' }
. ([scriptblock]::Create($join.Extent.Text))

$dir = Join-Path $TestRoot ("logs [test] " + [guid]::NewGuid())
$null = [IO.Directory]::CreateDirectory($dir)
$log = Join-Path $dir 'play.log'
$stdout = [Text.Encoding]::ASCII.GetBytes(('A' * 677))
$stderr = [byte[]](0xC3, 0xA9, 13, 10, 0, 255, 90)
[IO.File]::WriteAllBytes($log, $stdout)
[IO.File]::WriteAllBytes("$log.err", $stderr)
function Assert-Bytes($File, [byte[]]$Expected) {
    if ([Convert]::ToBase64String([IO.File]::ReadAllBytes($File)) -cne [Convert]::ToBase64String($Expected)) {
        throw "Unexpected bytes in $File"
    }
}
foreach ($file in @($log, "$log.err")) {
    $writer = [IO.File]::Open($file, 'Open', 'Write', 'ReadWrite')
    try {
        if (Join-PlayLog $log) { throw 'Copied while a writer was still open' }
    } finally {
        $writer.Dispose()
    }
    Assert-Bytes $log $stdout
    Assert-Bytes "$log.err" $stderr
}
$reader = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite')
try {
    if (!(Join-PlayLog $log)) { throw 'Could not append with a reader open' }
} finally {
    $reader.Dispose()
}
Assert-Bytes $log ($stdout + $stderr)
Assert-Bytes "$log.err" $stderr
"PowerShell $($PSVersionTable.PSVersion) passed both writer cases and byte-exact append with a reader"
