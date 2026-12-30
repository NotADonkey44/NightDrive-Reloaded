# Common end of the Windows packages' bin\launch.ps1, immediately after $p.WaitForExit().
$gameExit = $p.ExitCode
$p.Dispose()

function Join-PlayLog([string]$Path) {
    # A reader can stay open. A writer may still have buffered output, so wait for
    # both writers to close before copying. Never retry a partial append.
    $retries = 20
    $copying = $false
    for ($attempt = 0; $attempt -le $retries; $attempt++) {
        try {
            $source = [IO.File]::Open("$Path.err", 'Open', 'Read', 'Read')
            try {
                $target = [IO.File]::Open($Path, 'Open', 'Write', 'Read')
                try {
                    $null = $target.Seek(0, 'End')
                    $copying = $true
                    $source.CopyTo($target)
                    $target.Flush()
                } finally {
                    $target.Dispose()
                }
            } finally {
                $source.Dispose()
            }
            return $true
        } catch [IO.IOException] {
            if ($copying -or $attempt -eq $retries) { return $false }
            Start-Sleep -Milliseconds 50
        } catch {
            return $false
        }
    }
}

if (Join-PlayLog $log) {
    Remove-Item -LiteralPath "$log.err" -ErrorAction SilentlyContinue
} else {
    Write-Warning "Could not append play.log.err to play.log. Use Collect logs before starting again."
}
Write-Host "exit $gameExit"
exit $gameExit
