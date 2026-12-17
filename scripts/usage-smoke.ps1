# Full usage smoke test for the real MultiCrawler desktop app.
#
# Drives the debug Tauri app through Windows UI Automation using the stable
# DOM id handles (mc-*) documented in frontend/README.md. Uses an isolated
# APPDATA/LOCALAPPDATA/USERPROFILE/WEBVIEW2_USER_DATA_FOLDER tree and a local
# loopback fixture server. Never reads or writes the user's app data.
#
# Run from the repository root after building the debug app:
#   npm.cmd --prefix frontend run build
#   npm.cmd --prefix client run tauri -- build --debug --no-bundle
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/usage-smoke.ps1

[CmdletBinding()]
param(
    [switch]$KeepArtifacts
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "uia-helpers.ps1")

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$appExe = Join-Path $repoRoot "client\src-tauri\target\debug\multicrawler-client.exe"
$fixtureScript = Join-Path $PSScriptRoot "usage-fixture-server.mjs"

if (-not (Test-Path $appExe)) {
    throw "Debug app not found at $appExe. Build it before running this script."
}
if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    throw "Node.js is required to run the fixture server."
}

$tempRoot = Join-Path $env:TEMP ("opencode\mc-usage-smoke-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
$outputRoot = Join-Path $tempRoot "outputs\MultiCrawler"
$null = New-Item -ItemType Directory -Force -Path @(
    (Join-Path $tempRoot "appdata"),
    (Join-Path $tempRoot "localappdata"),
    (Join-Path $tempRoot "webview"),
    $outputRoot
)

function Write-Step([string]$Name) {
    Write-Host ""
    Write-Host "== $Name" -ForegroundColor Cyan
}

function Write-Ok([string]$Message) {
    Write-Host "   OK: $Message" -ForegroundColor Green
}

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) {
        throw "ASSERTION FAILED: $Message"
    }
}

function Click-Id([string]$Id, [int]$TimeoutSeconds = 20) {
    $element = Wait-UiaElement -Root $script:window -AutomationId $Id -TimeoutSeconds $TimeoutSeconds
    Invoke-UiaClick -Root $script:window -Element $element
    Start-Sleep -Milliseconds 200
}

function Click-ButtonName([string]$Name, [int]$TimeoutSeconds = 20) {
    $element = Get-UiaElement -Root $script:window -Name $Name -ControlType Button -TimeoutSeconds $TimeoutSeconds
    Invoke-UiaClick -Root $script:window -Element $element
    Start-Sleep -Milliseconds 200
}

function Click-Nav([string]$Id, [string]$Name) {
    try {
        Click-Id $Id 3
        return
    } catch {
        Click-ButtonName $Name 15
    }
}

function Click-Tab([string]$Name) {
    $element = $null
    try {
        $element = Get-UiaElement -Root $script:window -Name $Name -ControlType TabItem -TimeoutSeconds 2
    } catch {}
    if ($null -eq $element) {
        $element = Wait-UiaElement -Root $script:window -Name $Name -TimeoutSeconds 15
    }
    Invoke-UiaClick -Root $script:window -Element $element
    Start-Sleep -Milliseconds 250
}

function Set-IdValue([string]$Id, [string]$Value) {
    $element = Wait-UiaElement -Root $script:window -AutomationId $Id -TimeoutSeconds 20
    Set-UiaValue -Element $element -Value $Value
    Start-Sleep -Milliseconds 150
}

function Get-IdValue([string]$Id, [int]$TimeoutSeconds = 20) {
    $element = Wait-UiaElement -Root $script:window -AutomationId $Id -TimeoutSeconds $TimeoutSeconds
    return Get-UiaValue -Element $element
}

function Wait-Text([string]$Pattern, [int]$TimeoutSeconds = 30) {
    return Wait-UiaText -Root $script:window -Pattern $Pattern -TimeoutSeconds $TimeoutSeconds
}

function Get-FixtureRequests {
    $nonce = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $response = Invoke-RestMethod -Uri "http://127.0.0.1:$script:fixturePort/__requests?t=$nonce" -Headers @{ "Cache-Control" = "no-cache" } -TimeoutSec 5
    return @($response.requests)
}

function Get-RunIdFromDetail {
    $text = Get-UiaVisibleText -Root $script:window
    $match = [regex]::Match($text, "Run ID:\s*([0-9a-fA-F-]{36})")
    if (-not $match.Success) {
        throw "Could not find the run id in the Run Details view."
    }
    return $match.Groups[1].Value
}

function Get-DashboardDownloadedValue {
    try {
        $tile = Get-UiaElement -Root $script:window -AutomationId "mc-dashboard-downloaded-tile" -TimeoutSeconds 3
        $match = [regex]::Match($tile.Current.Name, "^Downloaded this session:\s*(.+)$")
        if ($match.Success) {
            return $match.Groups[1].Value.Trim()
        }
    } catch {}
    $names = Get-UiaNames -Root $script:window
    $index = [Array]::IndexOf($names, "Downloaded this session")
    if ($index -ge 0 -and ($index + 1) -lt $names.Length) {
        return $names[$index + 1]
    }
    throw "Could not find the Downloaded this session tile value."
}

function New-SiteThroughEditor {
    param(
        [string]$Name,
        [string]$RootUrl,
        [bool]$SelectUsageFlags,
        [bool]$SaveRaw,
        [switch]$StartRun
    )
    Click-Nav "mc-nav-sites" "Sites"
    $newButton = Wait-UiaElement -Root $script:window -AutomationId "mc-site-new" -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $newButton
    $nameInput = Wait-UiaElement -Root $script:window -AutomationId "site-name" -TimeoutSeconds 20
    Set-UiaValue -Element $nameInput -Value $Name
    $rootInput = Wait-UiaElement -Root $script:window -AutomationId "site-root_url" -TimeoutSeconds 20
    Set-UiaValue -Element $rootInput -Value $RootUrl
    $maxPages = Wait-UiaElement -Root $script:window -AutomationId "site-max_pages" -TimeoutSeconds 20
    Set-UiaValue -Element $maxPages -Value "50"
    $maxDepth = Wait-UiaElement -Root $script:window -AutomationId "site-max_depth" -TimeoutSeconds 20
    Set-UiaValue -Element $maxDepth -Value "5"
    $delay = Wait-UiaElement -Root $script:window -AutomationId "site-request_delay_ms" -TimeoutSeconds 20
    Set-UiaValue -Element $delay -Value "0"

    if ($SelectUsageFlags) {
        $patternButton = Get-UiaElement -Root $script:window -Name "Usage Flags" -ControlType Button -TimeoutSeconds 20
        Invoke-UiaClick -Root $script:window -Element $patternButton
        Start-Sleep -Milliseconds 200
        $null = Wait-Text "Selected pattern sets: Usage Flags"
        Write-Ok "Selected the Usage Flags pattern set"
    }

    if ($SaveRaw) {
        $saveRawSwitch = Get-UiaElement -Root $script:window -Name "Save raw responses" -TimeoutSeconds 20
        Invoke-UiaClick -Root $script:window -Element $saveRawSwitch
        Start-Sleep -Milliseconds 200
    }

    if ($StartRun) {
        Click-Id "mc-site-start-run"
        $null = Wait-UiaText -Root $script:window -Pattern "Run details" -TimeoutSeconds 30
        return
    }

    Click-Id "mc-site-save"
    $null = Wait-Text "Edit site"
    $savedName = Get-UiaValue -Element (Wait-UiaElement -Root $script:window -AutomationId "site-name" -TimeoutSeconds 20)
    Assert-True ($savedName -eq $Name) "Saved site name should be $Name (got '$savedName')"
    Write-Ok "Saved site '$Name' at $RootUrl"
}

$script:window = $null
$script:appProcess = $null
$script:nodeProcess = $null
$script:fixturePort = $null
$script:success = $false
$script:checks = New-Object System.Collections.Generic.List[string]

try {
    # Find a free loopback port and start the fixture server.
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $script:fixturePort = $listener.LocalEndpoint.Port
    $listener.Stop()

    Write-Step "Start loopback fixture server on port $($script:fixturePort)"
    $nodeStdout = Join-Path $tempRoot "fixture.out"
    $nodeStderr = Join-Path $tempRoot "fixture.err"
    $script:nodeProcess = Start-Process -FilePath "node" `
        -ArgumentList @("`"$fixtureScript`"", "$($script:fixturePort)", "8000") `
        -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $nodeStdout -RedirectStandardError $nodeStderr
    $fixtureReady = $false
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$($script:fixturePort)/" -TimeoutSec 2
            if ($response.StatusCode -eq 200) {
                $fixtureReady = $true
                break
            }
        } catch {}
        Start-Sleep -Milliseconds 200
    }
    Assert-True $fixtureReady "Fixture server did not become ready."
    Write-Ok "Fixture server ready"

    Write-Step "Initialize isolated app database and configure temp output root"
    # Keep USERPROFILE inherited: Chrome 159 rejects --user-data-dir debugging
    # when USERPROFILE is overridden, so isolate APPDATA/LOCALAPPDATA/WEBVIEW2
    # and preseed app_settings.output_root to a temp directory instead.
    function Start-IsolatedAppProcess {
        $info = New-Object System.Diagnostics.ProcessStartInfo
        $info.FileName = $appExe
        $info.UseShellExecute = $false
        $info.EnvironmentVariables["APPDATA"] = Join-Path $tempRoot "appdata"
        $info.EnvironmentVariables["LOCALAPPDATA"] = Join-Path $tempRoot "localappdata"
        $info.EnvironmentVariables["WEBVIEW2_USER_DATA_FOLDER"] = Join-Path $tempRoot "webview"
        $info.EnvironmentVariables["MULTICRAWLER_TEST_INSTANCE"] = "1"
        return [System.Diagnostics.Process]::Start($info)
    }

    $bootstrapApp = Start-IsolatedAppProcess
    $appDbPath = Join-Path $tempRoot "appdata\MultiCrawler\app.db"
    $dbDeadline = (Get-Date).AddSeconds(20)
    while (-not (Test-Path $appDbPath) -and (Get-Date) -lt $dbDeadline) {
        Start-Sleep -Milliseconds 200
    }
    Assert-True (Test-Path $appDbPath) "App database was not created at $appDbPath."
    Start-Sleep -Milliseconds 800
    if (-not $bootstrapApp.HasExited) {
        Stop-Process -Id $bootstrapApp.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500
    $seedScript = Join-Path $PSScriptRoot "usage-seed-app-db.mjs"
    & node $seedScript $appDbPath $outputRoot | Out-Null
    Assert-True ($LASTEXITCODE -eq 0) "Failed to seed isolated output_root."
    Write-Ok "Seeded isolated output root: $outputRoot"

    Write-Step "Launch isolated debug app with MULTICRAWLER_TEST_INSTANCE=1"
    $script:appProcess = Start-IsolatedAppProcess
    $script:window = Get-UiaAppWindow -ProcessId $script:appProcess.Id -TimeoutSeconds 45
    Focus-UiaWindow -Window $script:window
    $null = Wait-Text "Operations overview" 30
    Write-Ok "App window opened on the Dashboard (PID $($script:appProcess.Id))"

    Write-Step "Dashboard initial state"
    $initialDownload = Get-DashboardDownloadedValue
    Assert-True ($initialDownload -eq "0 B") "Initial downloaded total should be 0 B (got '$initialDownload')"
    $dashboardText = Get-UiaVisibleText -Root $script:window
    Assert-True ($dashboardText -match "Downloaded this session") "Dashboard should show the Downloaded this session tile."
    Write-Ok "Dashboard shows Downloaded this session = $initialDownload"

    Write-Step "Create a pattern set"
    Click-Nav "mc-nav-patterns" "Pattern Sets"
    Click-Id "mc-pattern-new"
    Set-IdValue "mc-pattern-name" "Usage Flags"
    Set-IdValue "mc-pattern-text-0" "flag{"
    Click-Id "mc-pattern-save"
    $null = Wait-Text 'Pattern set "Usage Flags" saved\.'
    Write-Ok "Pattern set saved"

    Write-Step "Configure app settings"
    Click-Nav "mc-nav-settings" "Settings"
    Set-IdValue "settings-global-concurrency" "4"
    Click-Id "mc-settings-save"
    $null = Wait-Text "Settings saved\."
    $savedConcurrency = Get-UiaValue -Element (Wait-UiaElement -Root $script:window -AutomationId "settings-global-concurrency" -TimeoutSeconds 20)
    Assert-True ($savedConcurrency -eq "4") "Saved global concurrency should be 4."
    Write-Ok "Settings saved with global concurrency 4"

    $mainRoot = "http://127.0.0.1:$($script:fixturePort)/"
    Write-Step "Save main fixture site with pattern set and raw saving"
    New-SiteThroughEditor -Name "Usage Smoke Site" -RootUrl $mainRoot -SelectUsageFlags $true -SaveRaw $true

    Write-Step "Start the main crawl batch"
    Click-Nav "mc-nav-dashboard" "Dashboard"
    $null = Wait-Text "Usage Smoke Site"
    # The site id is dynamic, so select the native checkbox by its accessible name.
    $siteCheckbox = Get-UiaElement -Root $script:window -Name "Usage Smoke Site" -ControlType CheckBox -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $siteCheckbox
    Start-Sleep -Milliseconds 250
    $startButton = Wait-UiaElement -Root $script:window -AutomationId "mc-batch-start" -TimeoutSeconds 10
    $deadline = (Get-Date).AddSeconds(5)
    while (-not $startButton.Current.IsEnabled -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 150
        $startButton = Wait-UiaElement -Root $script:window -AutomationId "mc-batch-start" -TimeoutSeconds 5
    }
    Assert-True $startButton.Current.IsEnabled "Start batch should be enabled after selecting the site."
    Click-Id "mc-batch-start"
    $null = Wait-Text "Batch overview" 30
    Write-Ok "Batch started and navigated to Batch overview"

    $rowDeadline = (Get-Date).AddSeconds(60)
    $completed = $false
    while ((Get-Date) -lt $rowDeadline) {
        $row = Get-UiaElement -Root $script:window -Name "Batch run Usage Smoke Site" -ControlType Group -TimeoutSeconds 5
        $rowNames = Get-UiaNames -Root $row
        if ($rowNames -contains "Completed") {
            $completed = $true
            break
        }
        if ($rowNames -contains "Failed" -or $rowNames -contains "Completed with errors") {
            throw "Main fixture batch run ended in an error state: $($rowNames -join ' | ')"
        }
        Start-Sleep -Milliseconds 400
    }
    Assert-True $completed "Main fixture batch run did not complete."
    Write-Ok "Main fixture batch run completed"

    Write-Step "Open Run Details and inspect each tab"
    $row = Get-UiaElement -Root $script:window -Name "Batch run Usage Smoke Site" -ControlType Group -TimeoutSeconds 10
    $openRun = Get-UiaElement -Root $row -Name "Open run" -TimeoutSeconds 10
    Invoke-UiaClick -Root $script:window -Element $openRun
    $null = Wait-Text "Run details" 30
    $runId = Get-RunIdFromDetail
    Assert-True ($runId.Length -ge 8) "Run ID should be visible."
    Write-Ok "Opened Run Details for run $runId"

    Click-Tab "links"
    $null = Wait-Text "Internal links" 20
    $linksText = Wait-Text "http://127\.0\.0\.1:$($script:fixturePort)/about" 30
    Assert-True ($linksText -match "http://127\.0\.0\.1:$($script:fixturePort)/about") "Links tab should show the fixture /about link."
    Write-Ok "Links tab lists internal links"

    Click-Tab "Chart"
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-chart-pages-table" -TimeoutSeconds 30
    $chartText = Wait-Text "4 pages" 30
    Assert-True (Test-UiaElement -Root $script:window -AutomationId "mc-chart-canvas") "Chart canvas should be present."
    Write-Ok "Chart tab rendered the internal graph (4 pages)"

    Click-Id "mc-chart-include-external"
    $chartText = Wait-Text "external\.example\.test" 30
    Assert-True ($chartText -match "external\.example\.test") "External links should appear in chart tables after toggling."
    Write-Ok "Chart external-links toggle loaded external nodes"

    Write-Step "Open the full-screen chart page"
    Click-Id "mc-chart-fullscreen-open"
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-chart-fullscreen-header" -TimeoutSeconds 20
    Assert-True (Test-UiaElement -Root $script:window -AutomationId "mc-chart-fullscreen-exit") "Full-screen exit control should be visible."
    Assert-True (-not (Test-UiaElement -Root $script:window -AutomationId "mc-nav-dashboard")) "Normal sidebar should be hidden on the full-screen chart page."
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-chart-pages-table" -TimeoutSeconds 20
    $null = Wait-UiaElement -Root $script:window -AutomationId "chart-run-chooser" -TimeoutSeconds 20
    $zoomButton = Wait-UiaElement -Root $script:window -Name "Zoom in" -TimeoutSeconds 10
    Invoke-UiaClick -Root $script:window -Element $zoomButton
    $null = Wait-Text "Link chart" 10
    Write-Ok "Full-screen chart page rendered without the shell and controls work"

    Click-Id "mc-chart-fullscreen-exit"
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-nav-dashboard" -TimeoutSeconds 20
    Write-Ok "Exited full-screen back to Run Details chart"

    Click-Tab "findings"
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-findings-table" -TimeoutSeconds 30
    $findingsText = Wait-Text "flag\{about_page\}" 30
    Assert-True ($findingsText -match "flag\{about_page\}") "Findings should include flag{about_page}."
    Write-Ok "Findings tab shows flag matches"

    Click-Tab "files"
    $null = Wait-Text "Run folder" 20
    $filesText = Wait-Text "saved" 20
    Assert-True ($filesText -match "saved") "Files tab should show the saved output directory."
    Assert-True (Test-UiaElement -Root $script:window -AutomationId "mc-files-table") "Files table should be present."
    Write-Ok "Files tab lists saved raw outputs"

    Click-Tab "log"
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-log-panel" -TimeoutSeconds 30
    $null = Wait-Text "Run started" 20
    Write-Ok "Log tab shows run log entries"

    Write-Step "Check Dashboard downloaded total"
    Click-Nav "mc-nav-dashboard" "Dashboard"
    $null = Wait-Text "Downloaded this session" 20
    $downloadTotal = Get-DashboardDownloadedValue
    Assert-True ($downloadTotal -ne "0 B") "Downloaded total should be non-zero after the fixture crawl (got '$downloadTotal')."
    Write-Ok "Dashboard Downloaded this session = $downloadTotal"

    Click-Nav "mc-nav-active" "Active runs"
    $null = Wait-Text "No active runs" 20
    Write-Ok "Active runs page is empty after completion"

    Write-Step "Use History View chart for the past run"
    Click-Nav "mc-nav-history" "History"
    $historyChartButton = Wait-UiaElement -Root $script:window -AutomationId "mc-history-chart-$runId" -TimeoutSeconds 30
    Invoke-UiaClick -Root $script:window -Element $historyChartButton
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-chart-pages-table" -TimeoutSeconds 30
    $pastChartText = Wait-Text "4 pages" 30
    Assert-True ($pastChartText -match "4 pages") "Historical run chart should render its pages."
    Write-Ok "History View chart opened the completed run in the chart tab"

    Write-Step "Verification queue + trigger URL fix"
    $challengeRoot = "http://127.0.0.1:$($script:fixturePort)/challenged"
    New-SiteThroughEditor -Name "Usage Challenge Site" -RootUrl $challengeRoot -SelectUsageFlags $false -SaveRaw $false -StartRun
    $alert = Wait-UiaElement -Root $script:window -AutomationId "mc-verification-alert" -TimeoutSeconds 30
    $alertDeadline = (Get-Date).AddSeconds(30)
    while ($alert.Current.Name -notmatch "1 pending" -and (Get-Date) -lt $alertDeadline) {
        Start-Sleep -Milliseconds 300
        $alert = Wait-UiaElement -Root $script:window -AutomationId "mc-verification-alert" -TimeoutSeconds 5
    }
    $alertName = $alert.Current.Name
    Assert-True ($alertName -match "1 pending") "Verification alert should show one pending host (got '$alertName')."
    Invoke-UiaClick -Root $script:window -Element $alert
    $null = Wait-Text "Verification queue" 20
    $challengeHandle = "127-0-0-1"
    $openBrowser = Wait-UiaElement -Root $script:window -AutomationId "mc-verification-open-$challengeHandle" -TimeoutSeconds 20
    $beforeRequests = @(Get-FixtureRequests)
    $challengedBefore = @($beforeRequests | Where-Object { $_.path -eq "/challenged" }).Count
    $rootBefore = @($beforeRequests | Where-Object { $_.path -eq "/" }).Count
    Invoke-UiaClick -Root $script:window -Element $openBrowser
    $null = Wait-Text "Waiting for you to finish" 30
    $challengedAfter = $challengedBefore
    $deadline = (Get-Date).AddSeconds(25)
    while ($challengedAfter -le $challengedBefore -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 400
        $afterRequests = @(Get-FixtureRequests)
        $challengedAfter = @($afterRequests | Where-Object { $_.path -eq "/challenged" }).Count
    }
    $rootAfter = @($afterRequests | Where-Object { $_.path -eq "/" }).Count
    $requestSummary = (@($afterRequests | ForEach-Object { "$($_.method) $($_.path)" }) -join ", ")
    Assert-True ($challengedAfter -gt $challengedBefore) "Visible verification browser did not request the triggering /challenged URL (before=$challengedBefore after=$challengedAfter requests=[$requestSummary])."
    Assert-True ($rootAfter -eq $rootBefore) "Visible verification browser should not have opened the origin root '/' (before=$rootBefore after=$rootAfter)."
    Write-Ok "Visible verification browser opened the triggering /challenged URL"

    $skipButton = Wait-UiaElement -Root $script:window -AutomationId "mc-verification-skip-$challengeHandle" -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $skipButton
    Start-Sleep -Milliseconds 400
    # Close the verification drawer so the run view/status is in the UIA tree.
    Focus-UiaWindow -Window $script:window
    [System.Windows.Forms.SendKeys]::SendWait("{ESC}")
    Start-Sleep -Milliseconds 300
    $closeButtons = $script:window.FindAll(
        $script:UiaTreeScope::Descendants,
        (New-Object System.Windows.Automation.PropertyCondition(
            $script:UiaAutomationElement::NameProperty,
            "Close"
        ))
    )
    foreach ($closeButton in $closeButtons) {
        if ($closeButton.Current.ControlType -eq [System.Windows.Automation.ControlType]::Button) {
            Invoke-UiaClick -Root $script:window -Element $closeButton
            Start-Sleep -Milliseconds 200
            break
        }
    }
    $null = Wait-Text "Completed with errors" 40
    Write-Ok "Skipped verification closed the browser and finished the challenge run"

    Write-Step "Pause, resume, and cancel a run"
    $slowRoot = "http://127.0.0.1:$($script:fixturePort)/slow-start"
    New-SiteThroughEditor -Name "Usage Slow Site" -RootUrl $slowRoot -SelectUsageFlags $false -SaveRaw $false -StartRun
    $null = Wait-Text "Run details" 20
    $pauseButton = Wait-UiaElement -Root $script:window -Name "Pause" -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $pauseButton
    $null = Wait-Text "Paused by you" 30
    $resumeButton = Wait-UiaElement -Root $script:window -Name "Resume" -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $resumeButton
    $null = Wait-Text "Running" 30
    $cancelButton = Wait-UiaElement -Root $script:window -Name "Cancel run" -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $cancelButton
    $null = Wait-Text "Cancel this run\?" 20
    $confirmCancel = Wait-UiaElement -Root $script:window -Name "Confirm cancel" -TimeoutSeconds 20
    Invoke-UiaClick -Root $script:window -Element $confirmCancel
    $null = Wait-Text "Cancelled" 40
    Write-Ok "Paused, resumed, and cancelled the slow run"

    Write-Step "Run chooser lists all runs including past runs"
    Click-Nav "mc-nav-history" "History"
    $historyChartButton = Wait-UiaElement -Root $script:window -AutomationId "mc-history-chart-$runId" -TimeoutSeconds 30
    Invoke-UiaClick -Root $script:window -Element $historyChartButton
    $null = Wait-UiaElement -Root $script:window -AutomationId "mc-chart-pages-table" -TimeoutSeconds 30
    $chooser = Wait-UiaElement -Root $script:window -AutomationId "chart-run-chooser" -TimeoutSeconds 20
    $chooserText = Get-UiaVisibleText -Root $script:window
    Assert-True ($chooserText -match "Run chooser") "Run chooser label should be visible."
    # Switch from the selected historical main run to another past run via the
    # native chooser keyboard selection and confirm the route changes.
    $chooser.SetFocus()
    Start-Sleep -Milliseconds 250
    [System.Windows.Forms.SendKeys]::SendWait("{HOME}")
    $switchDeadline = (Get-Date).AddSeconds(15)
    $switchedRunId = $runId
    while ($switchedRunId -eq $runId -and (Get-Date) -lt $switchDeadline) {
        Start-Sleep -Milliseconds 300
        try {
            $switchedRunId = Get-RunIdFromDetail
        } catch {}
    }
    if ($switchedRunId -eq $runId) {
        $chooser = Wait-UiaElement -Root $script:window -AutomationId "chart-run-chooser" -TimeoutSeconds 5
        $chooser.SetFocus()
        [System.Windows.Forms.SendKeys]::SendWait("{UP}")
        $switchDeadline = (Get-Date).AddSeconds(10)
        while ($switchedRunId -eq $runId -and (Get-Date) -lt $switchDeadline) {
            Start-Sleep -Milliseconds 300
            try {
                $switchedRunId = Get-RunIdFromDetail
            } catch {}
        }
    }
    Assert-True ($switchedRunId -ne $runId) "Run chooser selection did not navigate to another historical run."
    Write-Ok "Run chooser switched to historical run $switchedRunId"

    Write-Step "Final settings and dashboard re-check"
    Click-Nav "mc-nav-settings" "Settings"
    $settingsConcurrency = Get-UiaValue -Element (Wait-UiaElement -Root $script:window -AutomationId "settings-global-concurrency" -TimeoutSeconds 20)
    Assert-True ($settingsConcurrency -eq "4") "Global concurrency should still be 4."
    Write-Ok "Settings persisted"

    $script:success = $true
    Write-Host ""
    Write-Host "USAGE SMOKE PASSED" -ForegroundColor Green
    if ($KeepArtifacts) {
        Write-Host "  Isolated data kept at: $tempRoot"
    } else {
        Write-Host "  Isolated temp data will be cleaned up."
    }
} catch {
    Write-Host ""
    Write-Host "USAGE SMOKE FAILED: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "  Artifacts/logs: $tempRoot" -ForegroundColor Yellow
    throw
} finally {
    if ($null -ne $script:appProcess -and -not $script:appProcess.HasExited) {
        Stop-Process -Id $script:appProcess.Id -Force -ErrorAction SilentlyContinue
    }
    if ($null -ne $script:nodeProcess -and -not $script:nodeProcess.HasExited) {
        Stop-Process -Id $script:nodeProcess.Id -Force -ErrorAction SilentlyContinue
    }
    # Clean up any verification browser started against the isolated profile.
    try {
        Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
            Where-Object {
                $_.CommandLine -and
                $_.CommandLine.Contains($tempRoot) -and
                $_.Name -match "^(chrome|msedge|chromium)\.exe$"
            } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    } catch {}
    if ($script:success -and -not $KeepArtifacts) {
        Remove-Item -Recurse -Force $tempRoot -ErrorAction SilentlyContinue
    }
}
