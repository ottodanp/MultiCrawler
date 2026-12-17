# Windows UI Automation helpers used by scripts/usage-smoke.ps1.
# Requires Windows PowerShell 5+ and the built-in UIAutomation assemblies.

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class MultiCrawlerUiaNative {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extraInfo);
    public const uint LEFTDOWN = 0x0002;
    public const uint LEFTUP = 0x0004;
}
"@

$script:UiaAutomationElement = [System.Windows.Automation.AutomationElement]
$script:UiaTreeScope = [System.Windows.Automation.TreeScope]

function Get-UiaAppWindow {
    param(
        [Parameter(Mandatory = $true)][int]$ProcessId,
        [int]$TimeoutSeconds = 30
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $condition = New-Object System.Windows.Automation.PropertyCondition(
            $script:UiaAutomationElement::ProcessIdProperty,
            $ProcessId
        )
        $window = $script:UiaAutomationElement::RootElement.FindFirst(
            $script:UiaTreeScope::Descendants,
            $condition
        )
        if ($null -ne $window) {
            return $window
        }
        Start-Sleep -Milliseconds 200
    }
    throw "Timed out waiting for the MultiCrawler window (process $ProcessId)."
}

function Focus-UiaWindow {
    param([Parameter(Mandatory = $true)]$Window)
    try {
        $handle = [IntPtr]$Window.Current.NativeWindowHandle
        [void][MultiCrawlerUiaNative]::ShowWindow($handle, 9)
        [void][MultiCrawlerUiaNative]::SetForegroundWindow($handle)
    } catch {
        # Foreground activation is best-effort; UIA patterns still work.
    }
}

function Get-UiaElement {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [string]$AutomationId,
        [string]$Name,
        [string]$ControlType,
        [int]$TimeoutSeconds = 0
    )
    if (-not $AutomationId -and -not $Name) {
        throw "Get-UiaElement requires -AutomationId or -Name."
    }
    $deadline = (Get-Date).AddSeconds([Math]::Max(0, $TimeoutSeconds))
    do {
        $conditions = New-Object System.Collections.Generic.List[System.Windows.Automation.Condition]
        if ($AutomationId) {
            $conditions.Add((New-Object System.Windows.Automation.PropertyCondition(
                $script:UiaAutomationElement::AutomationIdProperty,
                $AutomationId
            )))
        }
        if ($Name) {
            $conditions.Add((New-Object System.Windows.Automation.PropertyCondition(
                $script:UiaAutomationElement::NameProperty,
                $Name
            )))
        }
        if ($ControlType) {
            $type = [System.Windows.Automation.ControlType]::$ControlType
            $conditions.Add((New-Object System.Windows.Automation.PropertyCondition(
                $script:UiaAutomationElement::ControlTypeProperty,
                $type
            )))
        }
        if ($conditions.Count -eq 1) {
            $condition = $conditions[0]
        } else {
            $condition = New-Object System.Windows.Automation.AndCondition($conditions.ToArray())
        }
        $element = $Root.FindFirst($script:UiaTreeScope::Descendants, $condition)
        if ($null -ne $element) {
            return $element
        }
        if ((Get-Date) -ge $deadline) {
            break
        }
        Start-Sleep -Milliseconds 200
    } while ($true)
    $parts = @()
    if ($AutomationId) { $parts += "AutomationId '$AutomationId'" }
    if ($Name) { $parts += "Name '$Name'" }
    if ($ControlType) { $parts += "ControlType '$ControlType'" }
    throw "Timed out waiting for UIA element with $($parts -join ', ')."
}

function Wait-UiaElement {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [string]$AutomationId,
        [string]$Name,
        [int]$TimeoutSeconds = 30
    )
    if ($AutomationId) {
        return Get-UiaElement -Root $Root -AutomationId $AutomationId -TimeoutSeconds $TimeoutSeconds
    }
    return Get-UiaElement -Root $Root -Name $Name -TimeoutSeconds $TimeoutSeconds
}

function Wait-UiaGone {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [string]$AutomationId,
        [string]$Name,
        [int]$TimeoutSeconds = 30
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        try {
            $null = Get-UiaElement -Root $Root -AutomationId $AutomationId -Name $Name
            Start-Sleep -Milliseconds 200
        } catch {
            return
        }
    } while ((Get-Date) -lt $deadline)
    $label = if ($AutomationId) { "AutomationId '$AutomationId'" } else { "Name '$Name'" }
    throw "Timed out waiting for UIA element with $label to disappear."
}

function Invoke-UiaClick {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)]$Element
    )
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        $pattern.Invoke()
        return
    } catch {}
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        $pattern.Toggle()
        return
    } catch {}
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
        $pattern.Select()
        return
    } catch {}
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.LegacyIAccessiblePattern]::Pattern)
        $pattern.DoDefaultAction()
        return
    } catch {}
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
        $pattern.Expand()
        return
    } catch {}
    Focus-UiaWindow -Window $Root
    $rect = $Element.Current.BoundingRectangle
    if ($rect.IsEmpty) {
        throw "Control '$($Element.Current.Name)' has no bounding rectangle for a click fallback."
    }
    $x = [int]($rect.Left + $rect.Width / 2)
    $y = [int]($rect.Top + $rect.Height / 2)
    [void][MultiCrawlerUiaNative]::SetCursorPos($x, $y)
    Start-Sleep -Milliseconds 60
    [MultiCrawlerUiaNative]::mouse_event([MultiCrawlerUiaNative]::LEFTDOWN, 0, 0, 0, [UIntPtr]::Zero)
    [MultiCrawlerUiaNative]::mouse_event([MultiCrawlerUiaNative]::LEFTUP, 0, 0, 0, [UIntPtr]::Zero)
}

function Set-UiaValue {
    param(
        [Parameter(Mandatory = $true)]$Element,
        [AllowEmptyString()][Parameter(Mandatory = $true)][string]$Value
    )
    for ($attempt = 0; $attempt -lt 3; $attempt++) {
        try {
            $top = $Element
            while ($true) {
                $parent = [System.Windows.Automation.TreeWalker]::ControlViewWalker.GetParent($top)
                if ($null -eq $parent -or $parent -eq $script:UiaAutomationElement::RootElement) {
                    break
                }
                $top = $parent
            }
            Focus-UiaWindow -Window $top
            Start-Sleep -Milliseconds 120
            $Element.SetFocus()
            Start-Sleep -Milliseconds 150
            [System.Windows.Forms.SendKeys]::SendWait("^a")
            [System.Windows.Forms.SendKeys]::SendWait("^{BACKSPACE}")
            if ($Value) {
                [System.Windows.Forms.Clipboard]::SetText($Value)
                Start-Sleep -Milliseconds 60
                [System.Windows.Forms.SendKeys]::SendWait("^v")
            }
            Start-Sleep -Milliseconds 250
            try {
                $current = Get-UiaValue -Element $Element
                if ($current -eq $Value) {
                    return
                }
            } catch {}
        } catch {}
    }
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        $pattern.SetValue($Value)
        return
    } catch {}
    throw "Could not set value on UIA control '$($Element.Current.Name)' to '$Value'."
}

function Get-UiaValue {
    param([Parameter(Mandatory = $true)]$Element)
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        return [string]$pattern.Current.Value
    } catch {
        return [string]$Element.Current.Name
    }
}

function Get-UiaVisibleText {
    param([Parameter(Mandatory = $true)]$Root)
    $all = $Root.FindAll(
        $script:UiaTreeScope::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    )
    $parts = New-Object System.Collections.Generic.List[string]
    foreach ($element in $all) {
        $name = $element.Current.Name
        if ($name) {
            $parts.Add($name)
        }
    }
    return ($parts -join "`n")
}

function Get-UiaNames {
    param([Parameter(Mandatory = $true)]$Root)
    $all = $Root.FindAll(
        $script:UiaTreeScope::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    )
    $names = New-Object System.Collections.Generic.List[string]
    foreach ($element in $all) {
        $name = $element.Current.Name
        if ($name) {
            $names.Add($name)
        }
    }
    return $names.ToArray()
}

function Test-UiaElement {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [string]$AutomationId,
        [string]$Name,
        [string]$ControlType
    )
    try {
        $null = Get-UiaElement -Root $Root -AutomationId $AutomationId -Name $Name -ControlType $ControlType
        return $true
    } catch {
        return $false
    }
}

function Wait-UiaText {
    param(
        [Parameter(Mandatory = $true)]$Root,
        [Parameter(Mandatory = $true)][string]$Pattern,
        [int]$TimeoutSeconds = 30
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $text = Get-UiaVisibleText -Root $Root
        if ($text -match $Pattern) {
            return $text
        }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $deadline)
    $tail = (Get-UiaVisibleText -Root $Root)
    if ($tail.Length -gt 1200) {
        $tail = $tail.Substring(0, 1200)
    }
    throw "Timed out waiting for visible text matching /$Pattern/. Current text:`n$tail"
}

function Select-UiaOption {
    param(
        [Parameter(Mandatory = $true)]$Element,
        [Parameter(Mandatory = $true)][string]$Value
    )
    try {
        $pattern = $Element.GetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern)
        $items = $pattern.Current.GetSelection()
        if ($items) {
            return
        }
    } catch {}
    try {
        $expand = $Element.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
        $expand.Expand()
        Start-Sleep -Milliseconds 150
    } catch {}
    $items = $Element.FindAll(
        $script:UiaTreeScope::Descendants,
        (New-Object System.Windows.Automation.PropertyCondition(
            $script:UiaAutomationElement::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::ListItem
        ))
    )
    foreach ($item in $items) {
        if ($item.Current.Name -eq $Value -or $item.Current.Name -like "*$Value*") {
            try {
                $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
                return
            } catch {}
        }
    }
    throw "Could not select option '$Value' in UIA control '$($Element.Current.Name)'."
}
