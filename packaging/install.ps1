# Firefly installer for Windows (PowerShell):
#   irm https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.ps1 | iex
# Downloads the latest release into %USERPROFILE%\.firefly (FIREFLY_HOME) and adds its bin
# folder to the user PATH. FIREFLY_REPO=owner/name and FIREFLY_VERSION=v0.7.0 are optional.
$ErrorActionPreference = "Stop"
$repo = if ($env:FIREFLY_REPO) { $env:FIREFLY_REPO } else { "backsourced/firefly" }
$home_dir = if ($env:FIREFLY_HOME) { $env:FIREFLY_HOME } else { Join-Path $env:USERPROFILE ".firefly" }
$arch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq "Arm64") { "arm64" } else { "x64" }
$asset = "firefly-windows-$arch.zip"
$url = if ($env:FIREFLY_VERSION) { "https://github.com/$repo/releases/download/$($env:FIREFLY_VERSION)/$asset" } else { "https://github.com/$repo/releases/latest/download/$asset" }
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("firefly-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
Write-Host "downloading $url"
Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp $asset)
New-Item -ItemType Directory -Force -Path $home_dir | Out-Null
Expand-Archive -Force -Path (Join-Path $tmp $asset) -DestinationPath $home_dir
Remove-Item -Recurse -Force $tmp
$bin = Join-Path $home_dir "bin"
$path = [Environment]::GetEnvironmentVariable("Path", "User")
if (-not ($path -split ";" | Where-Object { $_ -eq $bin })) {
    [Environment]::SetEnvironmentVariable("Path", "$path;$bin", "User")
    Write-Host "added $bin to your PATH (open a new terminal)"
}
# .ffb apps open with firefly when double-clicked
$cmd = "`"$bin\firefly.exe`" `"%1`" %*"
New-Item -Force -Path "HKCU:\Software\Classes\.ffb" -Value "Firefly.App" | Out-Null
New-Item -Force -Path "HKCU:\Software\Classes\Firefly.App\shell\open\command" -Value $cmd | Out-Null
Write-Host "Firefly installed in $bin. Try:  firefly new --app hello; cd hello; firefly run"
Write-Host "For 'firefly build', install a C compiler (e.g. 'winget install LLVM.LLVM' or MSYS2 gcc)."
