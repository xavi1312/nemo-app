# Builds nemo-gui for Windows x86_64 and packages it as
# nemo-gui-x86_64-pc-windows-msvc-setup.exe with Inno Setup 6
# (tools/nemo-gui.iss), with its .sha256 next to it.
#
#   pwsh tools/package-windows-gui.ps1 <output-dir>
#
# release.yml runs it through .github/workflows/package-gui-windows.yml, and it
# also works locally on Windows with Rust, Visual Studio's C++ tools and Inno
# Setup 6 (docs/spec/gui.md, «Instalador de Windows»).
#
# nemo-gui.exe uses the dynamic MSVC runtime (the prebuilt ONNX Runtime that
# `ort` links needs it), so the installer puts the Visual C++ runtime DLLs next
# to it: users never have to install the redistributable themselves.

param(
    [Parameter(Mandatory = $true)]
    [string]$OutputDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Target = 'x86_64-pc-windows-msvc'
$SetupName = "nemo-gui-$Target-setup.exe"

# $IsWindows only exists in PowerShell 6+; Windows PowerShell 5.1 is Windows.
if ($PSVersionTable.PSEdition -eq 'Core' -and -not $IsWindows) {
    Write-Error 'this script only runs on Windows'
}

function Invoke-Checked {
    param([string]$File, [string[]]$Arguments)
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$File failed with exit code $LASTEXITCODE"
    }
}

# The newest Microsoft.VC*.CRT folder of the Visual Studio that has the C++
# tools, for example ...\VC\Redist\MSVC\14.44.35112\x64\Microsoft.VC143.CRT.
function Find-VcRuntime {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) {
        throw "vswhere.exe not found; install Visual Studio with the C++ tools"
    }
    $vs = & $vswhere -latest -products * `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -property installationPath
    if (-not $vs) {
        throw 'no Visual Studio installation with the C++ tools was found'
    }
    $redist = Join-Path $vs 'VC\Redist\MSVC'
    $versions = Get-ChildItem $redist -Directory |
        Where-Object { $_.Name -match '^\d+(\.\d+)+$' } |
        Sort-Object { [version]$_.Name } -Descending
    foreach ($version in $versions) {
        $crt = Get-ChildItem (Join-Path $version.FullName 'x64') -Directory -Filter 'Microsoft.VC*.CRT' -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($crt) {
            return $crt.FullName
        }
    }
    throw "no x64 Microsoft.VC*.CRT folder under $redist"
}

function Find-Iscc {
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }
    foreach ($base in @(${env:ProgramFiles(x86)}, $env:ProgramFiles, (Join-Path $env:LOCALAPPDATA 'Programs'))) {
        if (-not $base) { continue }
        $candidate = Join-Path $base 'Inno Setup 6\ISCC.exe'
        if (Test-Path $candidate) {
            return $candidate
        }
    }
    throw 'ISCC.exe (Inno Setup 6) not found'
}

$root = Split-Path -Parent $PSScriptRoot
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
$out = (Resolve-Path $OutputDir).Path

Push-Location $root
try {
    Invoke-Checked cargo @('build', '--release', '--locked', '-p', 'nemo-gui', '--target', $Target)

    # `cargo pkgid` prints `path+file:///.../crates/gui#nemo-gui@X.Y.Z`.
    $pkgid = (& cargo pkgid -p nemo-gui).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw 'cargo pkgid failed'
    }
    $version = $pkgid.Substring($pkgid.LastIndexOf('@') + 1)
    if ($version -notmatch '^(\d+\.\d+\.\d+)') {
        throw "cannot read the nemo-gui version from '$pkgid'"
    }
    $numericVersion = $Matches[1]

    $stage = Join-Path ([IO.Path]::GetTempPath()) ("nemo-gui-stage-" + [guid]::NewGuid())
    New-Item -ItemType Directory -Path $stage | Out-Null
    try {
        Copy-Item "target\$Target\release\nemo-gui.exe" $stage
        $crt = Find-VcRuntime
        Copy-Item (Join-Path $crt '*.dll') $stage
        Write-Host "bundled the Visual C++ runtime from $crt"

        $setup = Join-Path $out $SetupName
        Remove-Item -Force -ErrorAction SilentlyContinue $setup, "$setup.sha256"
        Invoke-Checked (Find-Iscc) @(
            '/Qp',
            "/DAppVersion=$version",
            "/DNumericVersion=$numericVersion",
            "/DStageDir=$stage",
            "/DOutputDir=$out",
            (Join-Path $root 'tools\nemo-gui.iss')
        )
    }
    finally {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stage
    }

    if (-not (Test-Path $setup)) {
        throw "ISCC did not write $setup"
    }
    # The same format as `shasum -a 256`: lowercase hash, two spaces, name.
    $hash = (Get-FileHash -Algorithm SHA256 $setup).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$setup.sha256", "$hash  $SetupName`n")

    Write-Host "packaged Nemo $version`: $setup"
}
finally {
    Pop-Location
}
