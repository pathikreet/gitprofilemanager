<#
.SYNOPSIS
    Installs gpm into a WSL Linux distribution from Windows PowerShell.

.DESCRIPTION
    Checks that WSL is available with a Linux distribution, verifies curl is
    present inside the target distro, and runs the Linux gpm installer
    (scripts/install.sh) inside WSL.

.EXAMPLE
    irm https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.ps1 | iex

.EXAMPLE
    $env:GPM_VERSION = '0.1.0'; $env:GPM_DISTRO = 'Ubuntu'
    irm https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.ps1 | iex

.EXAMPLE
    .\scripts\install.ps1 -Version 0.1.0 -Distro Ubuntu
#>
[CmdletBinding()]
param(
    [string]$Version = $env:GPM_VERSION,
    [string]$Distro = $env:GPM_DISTRO,
    [string]$InstallerUrl = $env:GPM_INSTALLER_URL,
    [switch]$DryRun
)

& {
    Set-StrictMode -Version Latest
    $ErrorActionPreference = 'Stop'

    function ConvertFrom-WslText {
        param([object[]]$Lines)
        $result = @()
        foreach ($line in $Lines) {
            if ($null -eq $line) { continue }
            $clean = ([string]$line) -replace "`0", ''
            $clean = $clean.Trim([char]0xFEFF).Trim()
            if ($clean.Length -gt 0) {
                $result += $clean
            }
        }
        return $result
    }

    function Invoke-WslRaw {
        param(
            [string]$WslPath,
            [string[]]$Arguments
        )
        # Prevent Windows PowerShell 5.1 from turning native stderr lines into
        # terminating errors when the caller uses $ErrorActionPreference = 'Stop'.
        $ErrorActionPreference = 'Continue'
        $prevUtf8 = $env:WSL_UTF8
        try {
            $env:WSL_UTF8 = '1'
            $output = & $WslPath @Arguments 2>&1
            $exitCode = $LASTEXITCODE
        } finally {
            if ($null -eq $prevUtf8) {
                Remove-Item Env:WSL_UTF8 -ErrorAction SilentlyContinue
            } else {
                $env:WSL_UTF8 = $prevUtf8
            }
        }
        return [pscustomobject]@{
            Output   = @($output)
            ExitCode = $exitCode
        }
    }

    $normalizedVersion = ''
    if (-not [string]::IsNullOrWhiteSpace($Version)) {
        $normalizedVersion = $Version.Trim()
        if ($normalizedVersion -notmatch '^v?[0-9][0-9A-Za-z.+-]*$') {
            throw "gpm installer: Invalid release version '$normalizedVersion'. Expected a version like '0.1.0' or 'v0.1.0'."
        }
    }

    $resolvedUrl = 'https://raw.githubusercontent.com/pathikreet/gitprofilemanager/main/scripts/install.sh'
    if (-not [string]::IsNullOrWhiteSpace($InstallerUrl)) {
        $resolvedUrl = $InstallerUrl.Trim()
    }
    $parsedUri = $null
    if (
        $resolvedUrl -match '[\s\x00-\x1F\x7F]' -or
        -not [Uri]::TryCreate($resolvedUrl, [UriKind]::Absolute, [ref]$parsedUri) -or
        $parsedUri.Scheme -ne 'https'
    ) {
        throw "gpm installer: Installer URL must be a valid https:// URL without whitespace: '$resolvedUrl'."
    }
    $resolvedUrl = $parsedUri.AbsoluteUri

    $requestedDistro = ''
    if (-not [string]::IsNullOrWhiteSpace($Distro)) {
        $requestedDistro = $Distro.Trim()
        if ($requestedDistro.StartsWith('-') -or $requestedDistro -match '[\x00-\x1F\x7F]') {
            throw "gpm installer: Invalid WSL distribution name '$requestedDistro'."
        }
    }

    $wslCommand = Get-Command wsl.exe -ErrorAction SilentlyContinue
    if ($null -eq $wslCommand) {
        throw "gpm installer: WSL (wsl.exe) was not found. Install WSL by running 'wsl --install' in an elevated PowerShell window, restart if prompted, and rerun this installer."
    }
    $wslExe = $wslCommand.Source

    $listResult = Invoke-WslRaw -WslPath $wslExe -Arguments @('-l', '-q')
    $installedDistros = @(ConvertFrom-WslText -Lines $listResult.Output)
    if ($listResult.ExitCode -ne 0 -or $installedDistros.Count -eq 0) {
        throw "gpm installer: No WSL Linux distribution is installed or WSL is not ready. Run 'wsl --install' (or 'wsl --install -d Ubuntu') in an elevated PowerShell window, complete setup, and rerun this installer."
    }

    $targetDistro = ''
    if ($requestedDistro.Length -gt 0) {
        $matched = $installedDistros | Where-Object { $_ -ieq $requestedDistro } | Select-Object -First 1
        if ($null -eq $matched) {
            $available = $installedDistros -join ', '
            throw "gpm installer: WSL distribution '$requestedDistro' was not found. Installed distributions: $available."
        }
        $targetDistro = [string]$matched
    }

    $distroPrefix = @()
    if ($targetDistro.Length -gt 0) {
        $distroPrefix = @('-d', $targetDistro)
        $distroLabel = $targetDistro
    } else {
        $distroLabel = '(default WSL distro)'
    }

    if ($null -ne (Get-Command git.exe -ErrorAction SilentlyContinue)) {
        Write-Warning 'Git for Windows was detected. gpm installs inside WSL and manages Git inside your WSL distribution separately from Windows Git.'
    }

    # Avoid double quotes in the inline POSIX sh command so argument passing stays
    # identical across Windows PowerShell 5.1 and PowerShell 7+.
    $shCommand = 'set -eu; tmp=$(mktemp /tmp/gpm-install.XXXXXXXX); trap ''rm -f -- $tmp'' EXIT; curl -fsSL --proto =https --proto-redir =https -o $tmp -- $1; case ${2-} in '''') sh $tmp;; *) sh $tmp $2;; esac'

    $installArgs = @($distroPrefix + @('--', 'sh', '-c', $shCommand, 'gpm-wsl-install', $resolvedUrl))
    if ($normalizedVersion.Length -gt 0) {
        $installArgs += $normalizedVersion
    }

    if ($DryRun) {
        Write-Output "Dry run: would install gpm into WSL distro: $distroLabel"
        Write-Output "Installer URL: $resolvedUrl"
        if ($normalizedVersion.Length -gt 0) {
            Write-Output "Requested version: $normalizedVersion"
        } else {
            Write-Output 'Requested version: latest'
        }
        Write-Output "WSL command: $wslExe $($installArgs -join ' ')"
        return
    }

    $unameResult = Invoke-WslRaw -WslPath $wslExe -Arguments ($distroPrefix + @('--', 'uname', '-s'))
    $unameText = (ConvertFrom-WslText -Lines $unameResult.Output) -join ' '
    if ($unameResult.ExitCode -ne 0 -or $unameText -ne 'Linux') {
        throw "gpm installer: Target WSL distribution '$distroLabel' did not report Linux (uname -s: '$unameText'). Verify the distro is running with 'wsl -l -v' or select one with -Distro / `$env:GPM_DISTRO."
    }

    # Prebuilt Linux binaries target *-unknown-linux-gnu (glibc). Reject musl-based
    # distros such as Alpine before checking curl or downloading an incompatible binary.
    $glibcCheckCmd = 'arch=$(uname -m); case $arch in x86_64|amd64|aarch64|arm64) ;; *) printf ''%s\n'' $arch; exit 11;; esac; if command -v ldd >/dev/null 2>&1; then out=$(ldd --version 2>&1 || true); case $out in *musl*|*MUSL*) exit 10;; *GLIBC*|*GNU*) exit 0;; esac; fi; case $arch in x86_64|amd64) { [ -e /lib64/ld-linux-x86-64.so.2 ] || [ -e /lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 ] || [ -e /lib/ld-linux-x86-64.so.2 ]; } && exit 0;; aarch64|arm64) { [ -e /lib/ld-linux-aarch64.so.1 ] || [ -e /lib/aarch64-linux-gnu/ld-linux-aarch64.so.1 ] || [ -e /lib64/ld-linux-aarch64.so.1 ]; } && exit 0;; esac; exit 10'
    $glibcCheck = Invoke-WslRaw -WslPath $wslExe -Arguments ($distroPrefix + @('--', 'sh', '-c', $glibcCheckCmd))
    if ($glibcCheck.ExitCode -eq 10) {
        $available = $installedDistros -join ', '
        throw "gpm installer: WSL distribution '$distroLabel' appears to use musl libc (for example, Alpine) or is missing glibc. Prebuilt Linux gpm binaries require glibc (such as Ubuntu, Debian, Fedora, or Arch). Installed distributions: $available. Retry with -Distro <name> or `$env:GPM_DISTRO='<name>' (for example, Ubuntu)."
    }
    if ($glibcCheck.ExitCode -eq 11) {
        $archText = (ConvertFrom-WslText -Lines $glibcCheck.Output) -join ' '
        throw "gpm installer: Unsupported Linux architecture '$archText' in WSL distribution '$distroLabel'. Supported architectures: x86_64, aarch64."
    }
    if ($glibcCheck.ExitCode -ne 0) {
        $detail = (ConvertFrom-WslText -Lines $glibcCheck.Output) -join ' '
        throw "gpm installer: Could not verify glibc support in WSL distribution '$distroLabel' (exit $($glibcCheck.ExitCode): $detail)."
    }

    $curlCheck = Invoke-WslRaw -WslPath $wslExe -Arguments ($distroPrefix + @('--', 'sh', '-c', 'command -v curl >/dev/null 2>&1'))
    if ($curlCheck.ExitCode -ne 0) {
        throw "gpm installer: 'curl' is not installed in WSL distribution '$distroLabel'. Install it inside WSL (Ubuntu/Debian: 'sudo apt update && sudo apt install -y curl'; Fedora: 'sudo dnf install -y curl'; Arch: 'sudo pacman -S curl') and rerun this installer."
    }

    Write-Output "Installing gpm into WSL distribution: $distroLabel"
    & $wslExe @installArgs
    if ($LASTEXITCODE -ne 0) {
        throw "gpm installer: Installation inside WSL failed with exit code $LASTEXITCODE."
    }

    if ($targetDistro.Length -gt 0) {
        Write-Output "Run gpm inside WSL with: wsl -d $targetDistro gpm --version"
    } else {
        Write-Output 'Run gpm inside WSL with: wsl gpm --version'
    }
}
