# Reuse the installed mock runner without changing its other projects' test lists.
$ErrorActionPreference = 'Stop'
$runner = Get-Content 'D:\Playwright-Portable\run-ui-tests.ps1' -Raw -Encoding UTF8
$runner = $runner -replace '(?s)\$Scripts = @\(.*?\)', '$Scripts = @(''scripts/test-chain-browser.mjs'')'
$runner = $runner.Replace('/scripts/ui-smoke/index.html', '/index.html').Replace('/10', '/1')
& ([scriptblock]::Create($runner))
