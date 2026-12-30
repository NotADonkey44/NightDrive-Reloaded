# Capture the Night Drive launcher's own pages as PNG screenshots.
#
# Only our launcher's window is captured, cropped to its DWM frame bounds, so
# no game footage and no desktop content ends up in the image.
#
# Navigation uses UI Automation's InvokePattern, so it does not rely on pixel
# coordinates and cannot silently capture the wrong page.

param(
    [Parameter(Mandatory = $true)][string]$Launcher,
    [Parameter(Mandatory = $true)][string]$Output,
    [string]$Pages = 'play,controls,settings,smoother'
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing

Add-Type -Namespace Win32 -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
[DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(
    IntPtr h, int attr, out RECT r, int size);
[StructLayout(LayoutKind.Sequential)]
public struct RECT { public int Left, Top, Right, Bottom; }
'@

[Win32.Native]::SetProcessDPIAware() | Out-Null
New-Item -ItemType Directory -Force -Path $Output | Out-Null

$labels = @{
    play = 'Play'; smoother = 'Preparation'; settings = 'Launcher'
    graphics = 'Graphics'; audio = 'Audio'; performance = 'Performance'; mods = 'Mods'
    controls = 'Controls'; activity = 'Activity'
}

$proc = Start-Process -FilePath $Launcher -PassThru
Write-Host "launched pid $($proc.Id)"
Start-Sleep -Seconds 14
$proc.Refresh()
$hwnd = $proc.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) { $proc.Kill(); throw 'no main window' }

[Win32.Native]::ShowWindow($hwnd, 9) | Out-Null
[Win32.Native]::SetForegroundWindow($hwnd) | Out-Null
Start-Sleep -Milliseconds 1500

$root = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)
if ($null -eq $root) { $proc.Kill(); throw 'UIA root unavailable' }

$crcs = @{}
foreach ($page in ($Pages -split ',')) {
    $page = $page.Trim()
    $label = $labels[$page]
    if (-not $label) { throw "unknown page '$page'" }

    $cond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty, $label)
    $el = $root.FindFirst(
        [System.Windows.Automation.TreeScope]::Descendants, $cond)
    if ($null -eq $el) { $proc.Kill(); throw "nav '$label' not found" }

    $pat = $null
    if (-not $el.TryGetCurrentPattern(
            [System.Windows.Automation.InvokePattern]::Pattern, [ref]$pat)) {
        $proc.Kill(); throw "nav '$label' has no InvokePattern"
    }
    ([System.Windows.Automation.InvokePattern]$pat).Invoke()
    Start-Sleep -Milliseconds 1700

    # Confirm the page actually changed by reading the visible heading.
    $hCond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Text)
    $texts = $root.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants, $hCond)
    $names = @()
    foreach ($t in $texts) { $names += $t.Current.Name }
    $headingOk = $names -contains $label

    $rect = New-Object Win32.Native+RECT
    $size = [System.Runtime.InteropServices.Marshal]::SizeOf($rect)
    $hr = [Win32.Native]::DwmGetWindowAttribute($hwnd, 9, [ref]$rect, $size)
    if ($hr -ne 0) { throw 'DwmGetWindowAttribute failed' }

    $width = $rect.Right - $rect.Left
    $height = $rect.Bottom - $rect.Top
    $bmp = New-Object System.Drawing.Bitmap $width, $height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($rect.Left, $rect.Top, 0, 0,
        (New-Object System.Drawing.Size $width, $height))
    $g.Dispose()

    $path = Join-Path $Output "$page.png"
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()

    $hash = (Get-FileHash $path -Algorithm SHA256).Hash.Substring(0, 16)
    $crcs[$page] = $hash
    $kb = [math]::Round((Get-Item $path).Length / 1KB)
    Write-Host ("saved {0}.png {1}x{2} {3} KiB sha={4} heading_visible={5}" -f `
        $page, $width, $height, $kb, $hash, $headingOk)
    if (-not $headingOk) { Write-Host "WARNING: '$label' heading not on screen" }
}

$proc.Kill()
$unique = ($crcs.Values | Sort-Object -Unique).Count
if ($unique -eq $crcs.Count) { Write-Host 'DISTINCT ok' }
else { Write-Host "WARNING: duplicate frames $($crcs | Out-String)" }
