# Firefly installer for Windows (PowerShell):
#   irm https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.ps1 | iex
# Downloads the latest release, or uses the files next to this script in an unpacked download.
# Installs into %USERPROFILE%\.firefly (FIREFLY_HOME) and adds its bin folder to the user PATH.
# FIREFLY_REPO=owner/name and FIREFLY_VERSION=v0.9.0 are optional.
& {
    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue" # the progress bar makes downloads many times slower
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $repo = if ($env:FIREFLY_REPO) { $env:FIREFLY_REPO } else { "backsourced/firefly" }
    $home_dir = if ($env:FIREFLY_HOME) { $env:FIREFLY_HOME } else { Join-Path $env:USERPROFILE ".firefly" }
    $bin = Join-Path $home_dir "bin"
    $tmp = $null
    if ($PSScriptRoot -and (Test-Path (Join-Path $PSScriptRoot "bin\firefly.exe"))) {
        $from = $PSScriptRoot
    } else {
        # one download for all PCs: Windows on ARM runs x64 programs too
        $asset = "firefly-windows-x64.zip"
        $url = if ($env:FIREFLY_VERSION) { "https://github.com/$repo/releases/download/$($env:FIREFLY_VERSION)/$asset" } else { "https://github.com/$repo/releases/latest/download/$asset" }
        $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("firefly-" + [guid]::NewGuid())
        New-Item -ItemType Directory -Path $tmp | Out-Null
        $zip = Join-Path $tmp $asset
        Write-Host "downloading $url"
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
        Invoke-WebRequest -UseBasicParsing -Uri "$url.sha256" -OutFile "$zip.sha256"
        $want = ((Get-Content -Raw "$zip.sha256") -split "\s+")[0]
        if ((Get-FileHash -Algorithm SHA256 $zip).Hash -ne $want) { throw "the download does not match its checksum; nothing was installed" }
        Expand-Archive -Path $zip -DestinationPath $tmp
        $from = Join-Path $tmp "firefly-windows-x64"
    }
    New-Item -ItemType Directory -Force -Path $bin, (Join-Path $home_dir "lib") | Out-Null
    $exe = Join-Path $bin "firefly.exe"
    if (Test-Path $exe) {
        # a running program cannot be overwritten, but it can be renamed
        $old = Join-Path $bin "firefly.old"
        Remove-Item -Force -ErrorAction SilentlyContinue $old
        Move-Item -Force $exe $old
    }
    Copy-Item (Join-Path $from "bin\firefly.exe") $exe
    Copy-Item (Join-Path $from "lib\*.ffx") (Join-Path $home_dir "lib")
    if ($tmp) { Remove-Item -Recurse -Force $tmp }
    $version = & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "the installed firefly did not start" }
    $path = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ("$path" -split ";" | Where-Object { $_ -eq $bin })) {
        [Environment]::SetEnvironmentVariable("Path", (("$path".TrimEnd(";"), $bin) | Where-Object { $_ }) -join ";", "User")
        Write-Host "Added $bin to your PATH: open a new terminal to use it."
    }
    # .ffb apps open with firefly when double-clicked
    $cmd = "`"$exe`" `"%1`" %*"
    New-Item -Force -Path "HKCU:\Software\Classes\.ffb" -Value "Firefly.App" | Out-Null
    New-Item -Force -Path "HKCU:\Software\Classes\Firefly.App\shell\open\command" -Value $cmd | Out-Null
    Write-Host "Installed $version in $exe"
    Write-Host "'firefly run' works now. 'firefly build' also needs clang and the Visual Studio C++ build tools:"
    Write-Host "    winget install LLVM.LLVM"
    Write-Host "    winget install Microsoft.VisualStudio.2022.BuildTools --override `"--passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended`""
    Write-Host "Try:  firefly new --app hello; cd hello; firefly run"
}
