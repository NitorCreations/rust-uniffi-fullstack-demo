#Requires -Version 5.1
[CmdletBinding()]
param(
    [Alias('e')]
    [switch]$Emulator,

    [Alias('h')]
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

# Find a native executable without using PowerShell aliases such as curl.
function Find-Application {
    param([string]$Name)

    (Get-Command -Name $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
}

# Run a required installer or command, keeping interactive output and checking its exit status.
function Invoke-SetupCommand {
    param([string]$Executable, [string[]]$Arguments)

    $command = (@($Executable) + $Arguments) -join ' '
    if ($env:DRY_RUN -ceq 'true' -or $env:DRYRUN -ceq 'true') {
        Write-Host "DRYRUN: $command"
        return
    }
    Write-Host "Running: $command"
    & $Executable @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "$Executable exited with code $LASTEXITCODE. Check its output and rerun."
    }
}

# Run an optional native check quietly and return its stdout or, with -StatusOnly, its success status.
function Invoke-NativeProbe {
    param([string]$Executable, [string[]]$Arguments, [switch]$StatusOnly)

    # Windows PowerShell can turn redirected native stderr into PowerShell errors.
    $ErrorActionPreference = 'SilentlyContinue'
    $success = $false
    if ($Executable) {
        $global:LASTEXITCODE = $null
        $output = & $Executable @Arguments 2>$null
        $success = $global:LASTEXITCODE -eq 0
    }
    if ($StatusOnly) {
        return $success
    }
    if ($success) {
        $output
    }
}

# Prepend a directory for the rest of the setup and the current PowerShell session.
function Add-SetupPath {
    param([string]$Directory)

    $env:Path = "$Directory;$env:Path"
}

# Read the JDK and Android platform versions from the Gradle project, regardless of line endings.
function Get-AndroidVersions {
    $java = Select-String -LiteralPath 'android/app/build.gradle.kts' -Pattern '^\s*languageVersion = JavaLanguageVersion\.of\(([0-9]+)\)$' | Select-Object -First 1
    $sdk = Select-String -LiteralPath 'android/app/build.gradle.kts' -Pattern '^\s*compileSdk = ([0-9]+)$' | Select-Object -First 1
    if (-not $java -or -not $sdk) {
        throw 'Could not read the JDK version or compileSdk from the Gradle project.'
    }
    @{
        Java = $java.Matches[0].Groups[1].Value
        Sdk = $sdk.Matches[0].Groups[1].Value
    }
}

# Resolve Scoop's configured root and expose its shims in this session.
function Initialize-Scoop {
    $root = $env:SCOOP
    if (-not $root) {
        $configHome = if ($env:XDG_CONFIG_HOME) { $env:XDG_CONFIG_HOME } else { Join-Path $env:USERPROFILE '.config' }
        $configPath = Join-Path $configHome 'scoop/config.json'
        if (Test-Path -LiteralPath $configPath -PathType Leaf) {
            $root = (Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json).root_path
        }
        if (-not $root) {
            $root = Join-Path $env:USERPROFILE 'scoop'
        }
    }
    $shims = Join-Path $root 'shims'
    $shim = Join-Path $shims 'scoop.ps1'
    if (-not (Test-Path -LiteralPath $shim -PathType Leaf)) {
        throw 'Install Scoop as your regular user (https://scoop.sh/), then reopen your shell and rerun. Set SCOOP to its root if needed.'
    }
    Add-SetupPath $shims
    $powershell = Find-Application 'pwsh'
    if (-not $powershell -and $PSVersionTable.PSEdition -eq 'Core') {
        $candidate = Join-Path $PSHOME 'pwsh.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $powershell = $candidate
        }
    }
    if (-not $powershell) {
        $powershell = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
    }
    @{
        Root = $root
        Shims = $shims
        Shim = $shim
        PowerShell = $powershell
    }
}

# Run Scoop in its own PowerShell process so its exit status is available to setup.
function Invoke-ScoopInstallCommand {
    param([hashtable]$Scoop, [string[]]$Arguments)

    Invoke-SetupCommand $Scoop.PowerShell (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $Scoop.Shim) + $Arguments)
}

# Ask Scoop for the actual app directory, including non-junction installs.
function Get-ScoopPrefix {
    param([hashtable]$Scoop, [string]$Package)

    $prefix = Invoke-NativeProbe $Scoop.PowerShell @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $Scoop.Shim, 'prefix', $Package)
    if ($prefix -is [string] -and (Test-Path -LiteralPath $prefix -PathType Container)) {
        $prefix
    }
}

# Add an official Scoop bucket only if it is missing.
function Add-ScoopBucket {
    param([hashtable]$Scoop, [string]$Bucket)

    if (-not (Test-Path -LiteralPath (Join-Path $Scoop.Root "buckets/$Bucket") -PathType Container)) {
        Invoke-ScoopInstallCommand $Scoop @('bucket', 'add', $Bucket)
    }
}

# Install an exact package ID from WinGet.
function Install-WinGetPackage {
    param([string]$Package, [string[]]$Options = @())

    $winget = Find-Application 'winget.exe'
    if (-not $winget) {
        throw "WinGet is required for $Package. Install or update App Installer, reopen your shell, and rerun."
    }
    Invoke-SetupCommand $winget (@('install', '--id', $Package, '--exact', '--source', 'winget') + $Options)
}

# Verify the x64 MSVC linker tools and a Windows 10 or 11 SDK.
function Test-WindowsMsvc {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere -PathType Leaf)) {
        return $false
    }
    $vcvars = Invoke-NativeProbe $vswhere @('-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-find', 'VC\Auxiliary\Build\vcvars64.bat')
    if (-not $vcvars) {
        return $false
    }
    foreach ($root in @('HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots')) {
        $kits = (Get-ItemProperty -LiteralPath $root -ErrorAction SilentlyContinue).KitsRoot10
        if ($kits -and (Get-ChildItem -Path (Join-Path $kits 'Lib/*/um/x64/kernel32.lib') -File -ErrorAction SilentlyContinue)) {
            return $true
        }
    }
    return $false
}

# Install the C++ workload if needed and stop if installation or a reboot is still pending.
function Initialize-WindowsMsvc {
    if (Test-WindowsMsvc) {
        return
    }
    $guidance = 'In Visual Studio Installer, finish installing Desktop development with C++ (MSVC x64/x86 and a Windows 10 or 11 SDK). Restart Windows if prompted, then rerun.'
    try {
        Install-WinGetPackage 'Microsoft.VisualStudio.2022.BuildTools' @('--override', '--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
    } catch {
        throw "$($_.Exception.Message)`n$guidance"
    }
    if (-not (Test-WindowsMsvc)) {
        throw $guidance
    }
}

# Check whether Android Studio is already installed (standard, JetBrains Toolbox, PATH, or Scoop).
function Test-AndroidStudioInstalled {
    param([hashtable]$Scoop)

    if (Find-Application 'studio64') {
        return $true
    }
    $programFiles = if ($env:ProgramW6432) { $env:ProgramW6432 } else { $env:ProgramFiles }
    if (Test-Path -LiteralPath (Join-Path $programFiles 'Android/Android Studio/bin/studio64.exe') -PathType Leaf) {
        return $true
    }

    $toolboxRoots = @((Join-Path $env:LOCALAPPDATA 'Programs'), (Join-Path $env:LOCALAPPDATA 'JetBrains/Toolbox'))
    $toolboxSettings = Join-Path $env:LOCALAPPDATA 'JetBrains/Toolbox/.settings.json'
    if (Test-Path -LiteralPath $toolboxSettings -PathType Leaf) {
        try {
            $installLocation = (Get-Content -LiteralPath $toolboxSettings -Raw | ConvertFrom-Json).install_location
            if ($installLocation) {
                $toolboxRoots += $installLocation
            }
        } catch {
            # Ignore unreadable Toolbox settings and continue checking default paths.
        }
    }
    foreach ($root in $toolboxRoots) {
        if ((Get-ChildItem -Path (Join-Path $root 'Android Studio*/bin/studio64.exe') -File -ErrorAction SilentlyContinue) -or
            (Get-ChildItem -Path (Join-Path $root 'apps/AndroidStudio/*/*/bin/studio64.exe') -File -ErrorAction SilentlyContinue)) {
            return $true
        }
    }

    $studio = Get-ScoopPrefix $Scoop 'android-studio'
    ($studio -and (Test-Path -LiteralPath (Join-Path $studio 'bin/studio64.exe') -PathType Leaf))
}

# Reuse existing CLI tools and GUI apps, and install those that are missing.
function Initialize-WindowsApps {
    param([hashtable]$Scoop)

    $tools = @('curl', 'gh', 'rg', 'jq', 'prek', 'shfmt', 'cmake', 'ninja', 'pg_dump')
    $packages = foreach ($tool in $tools) {
        if (-not (Find-Application $tool)) {
            switch ($tool) {
                'rg' { 'ripgrep' }
                'pg_dump' { 'postgresql' }
                default { $tool }
            }
        }
    }
    if ($packages) {
        Add-ScoopBucket $Scoop 'main'
        Invoke-ScoopInstallCommand $Scoop (@('install') + $packages)
    }
    foreach ($tool in $tools) {
        if (-not (Find-Application $tool)) {
            throw "Scoop did not make $tool available on PATH. Check the installation and rerun."
        }
    }

    $programFiles = if ($env:ProgramW6432) { $env:ProgramW6432 } else { $env:ProgramFiles }
    $wingetLinks = Join-Path $env:LOCALAPPDATA 'Microsoft/WinGet/Links'
    if (Test-Path -LiteralPath $wingetLinks -PathType Container) {
        Add-SetupPath $wingetLinks
    }
    if (-not (Find-Application 'shellcheck')) {
        Install-WinGetPackage 'koalaman.shellcheck'
        if (Test-Path -LiteralPath $wingetLinks -PathType Container) {
            Add-SetupPath $wingetLinks
        }
        if (-not (Find-Application 'shellcheck')) {
            throw 'WinGet did not make shellcheck available on PATH. Check the installation and rerun.'
        }
    }

    $nasmDirs = @(
        (Join-Path $env:LOCALAPPDATA 'bin/NASM'),
        (Join-Path $programFiles 'NASM')
    )
    foreach ($dir in $nasmDirs) {
        if (Test-Path -LiteralPath (Join-Path $dir 'nasm.exe') -PathType Leaf) {
            Add-SetupPath $dir
            break
        }
    }
    if (-not (Find-Application 'nasm')) {
        Install-WinGetPackage 'NASM.NASM'
        foreach ($dir in $nasmDirs) {
            if (Test-Path -LiteralPath (Join-Path $dir 'nasm.exe') -PathType Leaf) {
                Add-SetupPath $dir
                break
            }
        }
        if (-not (Find-Application 'nasm')) {
            throw 'WinGet did not make nasm available on PATH. Check the installation and rerun.'
        }
    }

    if (-not (Test-AndroidStudioInstalled $Scoop)) {
        Add-ScoopBucket $Scoop 'extras'
        Invoke-ScoopInstallCommand $Scoop @('install', 'extras/android-studio')
        $studio = Get-ScoopPrefix $Scoop 'android-studio'
        if (-not $studio -or -not (Test-Path -LiteralPath (Join-Path $studio 'bin/studio64.exe') -PathType Leaf)) {
            throw 'Android Studio was not found after the Scoop install. Check the installer output and rerun.'
        }
    }
    if (-not (Invoke-NativeProbe (Find-Application 'docker') @('compose', 'version') -StatusOnly) -and
        -not (Test-Path -LiteralPath (Join-Path $programFiles 'Docker/Docker/Docker Desktop.exe') -PathType Leaf)) {
        Write-Host "`nDocker Desktop needs a supported Windows installation and WSL 2 for its default backend."
        Install-WinGetPackage 'Docker.DockerDesktop'
    }
}

# Find the Cargo bin directory in the configured Cargo home or its standard default.
function Get-CargoBin {
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    Join-Path $cargoHome 'bin'
}

# Locate rustup, set up the toolchain, and rebuild the Cargo utilities with it.
function Initialize-WindowsRust {
    param([hashtable]$Scoop, [string]$Toolchain)

    Add-SetupPath (Get-CargoBin)
    $rustup = Find-Application 'rustup'
    if (-not $rustup) {
        $prefix = Get-ScoopPrefix $Scoop 'rustup'
        if (-not $prefix) {
            Invoke-ScoopInstallCommand $Scoop @('install', 'rustup')
            $prefix = Get-ScoopPrefix $Scoop 'rustup'
            if (-not $prefix) {
                throw 'Scoop did not install rustup. Check its output and rerun.'
            }
        }
        # Scoop writes these to the user environment, which this process has not reloaded.
        $env:CARGO_HOME = Join-Path $prefix '.cargo'
        $env:RUSTUP_HOME = Join-Path $prefix '.rustup'
        Add-SetupPath (Get-CargoBin)
        $rustup = Find-Application 'rustup'
        if (-not $rustup) {
            throw "Scoop's rustup proxies are missing. Check the installation and rerun."
        }
    }
    Invoke-SetupCommand $rustup @('toolchain', 'install', $Toolchain, '--no-self-update', '--profile', 'minimal',
        '--component', 'clippy,rustfmt,llvm-tools-preview', '--target', 'aarch64-linux-android,x86_64-linux-android')
    if (-not (Invoke-NativeProbe $rustup @('default') -StatusOnly)) {
        Invoke-SetupCommand $rustup @('default', $Toolchain)
    }
    foreach ($tool in @('cargo-ndk', 'cargo-nextest', 'cargo-llvm-cov', 'cargo-deny')) {
        Invoke-SetupCommand $rustup @('run', $Toolchain, 'cargo', 'install', $tool, '--locked')
    }
    Invoke-SetupCommand $rustup @('run', $Toolchain, 'cargo', 'install', 'sqlx-cli', '--locked', '--no-default-features', '--features', 'postgres,rustls')
}

# Check the requested JDK major version and the tools required by Android builds.
function Test-JdkVersion {
    param([string]$JavaHome, [string]$Version)

    if (-not $JavaHome) {
        return $false
    }
    foreach ($tool in @('java', 'javac', 'jlink')) {
        if (-not (Test-Path -LiteralPath (Join-Path $JavaHome "bin/$tool.exe") -PathType Leaf)) {
            return $false
        }
    }
    $release = Join-Path $JavaHome 'release'
    (Test-Path -LiteralPath $release -PathType Leaf) -and
        (Select-String -LiteralPath $release -Pattern ('^JAVA_VERSION="{0}[."+-]' -f $Version) -Quiet)
}

# Reuse a compatible JDK or install Temurin from the Scoop Java bucket.
function Initialize-WindowsJdk {
    param([hashtable]$Scoop, [string]$Version)

    $javaHome = $env:JAVA_HOME
    if (-not (Test-JdkVersion $javaHome $Version)) {
        $package = "temurin$Version-jdk"
        $javaHome = Get-ScoopPrefix $Scoop $package
        if (-not (Test-JdkVersion $javaHome $Version)) {
            Add-ScoopBucket $Scoop 'java'
            Invoke-ScoopInstallCommand $Scoop @('install', "java/$package")
            $javaHome = Get-ScoopPrefix $Scoop $package
        }
    }
    if (-not (Test-JdkVersion $javaHome $Version)) {
        throw "A full JDK $Version with java, javac, and jlink is required. Fix JAVA_HOME and rerun."
    }
    $env:JAVA_HOME = $javaHome
    Add-SetupPath (Join-Path $javaHome 'bin')
}

# Locate Google's android CLI or install it with WinGet.
function Initialize-AndroidCli {
    param([string]$Sdk)

    $sdkCli = Join-Path $Sdk 'cmdline-tools/latest/bin/android.exe'
    if (Test-Path -LiteralPath $sdkCli -PathType Leaf) {
        return $sdkCli
    }

    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Microsoft/WinGet/Links'),
        (Join-Path $env:LOCALAPPDATA 'Programs/Google/AndroidCLI'),
        (Join-Path $env:USERPROFILE '.android/bin')
    )
    foreach ($dir in $candidates) {
        if (Test-Path -LiteralPath (Join-Path $dir 'android.exe') -PathType Leaf) {
            Add-SetupPath $dir
        }
    }
    $android = Find-Application 'android'
    if ($android) {
        return $android
    }

    Install-WinGetPackage 'Google.AndroidCLI'
    if ($env:DRY_RUN -ceq 'true' -or $env:DRYRUN -ceq 'true') {
        return 'android'
    }

    foreach ($dir in $candidates) {
        if (Test-Path -LiteralPath (Join-Path $dir 'android.exe') -PathType Leaf) {
            Add-SetupPath $dir
        }
    }
    $android = Find-Application 'android'
    if ($android) {
        return $android
    }
    $wingetPackage = Get-ChildItem -Path (Join-Path $env:LOCALAPPDATA 'Microsoft/WinGet/Packages/Google.AndroidCLI_*') `
        -Filter 'android.exe' -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($wingetPackage) {
        Add-SetupPath $wingetPackage.DirectoryName
        return $wingetPackage.FullName
    }
    throw 'Android CLI (android.exe) was not found after WinGet installation. Reopen your shell and rerun.'
}

# Install missing Android SDK packages, NDK, and optionally a default virtual device.
function Initialize-WindowsAndroidSdk {
    param([string]$Sdk, [string]$CompileSdk, [switch]$Emulator)

    $android = Initialize-AndroidCli $Sdk
    $cliArgs = @('--no-metrics', "--sdk=$Sdk")
    $packages = @()
    $installNdk = $false
    $installAvd = $false

    if (-not (Test-Path -LiteralPath (Join-Path $Sdk 'platform-tools/adb.exe') -PathType Leaf)) {
        $packages += 'platform-tools'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $Sdk "platforms/android-$CompileSdk.0/android.jar") -PathType Leaf) -and
        -not (Test-Path -LiteralPath (Join-Path $Sdk "platforms/android-$CompileSdk/android.jar") -PathType Leaf)) {
        $packages += "platforms/android-$CompileSdk.0"
    }
    if (-not (Test-Path -LiteralPath (Join-Path $Sdk "build-tools/$CompileSdk.0.0/aapt2.exe") -PathType Leaf)) {
        $packages += "build-tools/$CompileSdk.0.0"
    }
    if (-not (Test-Path -LiteralPath (Join-Path $Sdk 'emulator/emulator.exe') -PathType Leaf)) {
        $packages += 'emulator'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $Sdk 'cmdline-tools/latest/bin/avdmanager.bat') -PathType Leaf)) {
        $packages += 'cmdline-tools/latest'
    }

    $hasNdk = $false
    if ($env:ANDROID_NDK_HOME) {
        $hasNdk = Test-Path -LiteralPath (Join-Path $env:ANDROID_NDK_HOME 'source.properties') -PathType Leaf
        if (-not $hasNdk) {
            throw 'ANDROID_NDK_HOME does not point to an installed NDK. Fix it or unset it and rerun.'
        }
    }
    if (-not $hasNdk) {
        foreach ($ndk in (Get-ChildItem -LiteralPath (Join-Path $Sdk 'ndk') -Directory -ErrorAction SilentlyContinue)) {
            if (Test-Path -LiteralPath (Join-Path $ndk.FullName 'source.properties') -PathType Leaf) {
                $hasNdk = $true
                break
            }
        }
    }
    if (-not $hasNdk) {
        $installNdk = $true
    }

    $avdProfileToCreate = $null
    if ($Emulator) {
        $hasTestImage = $false
        for ($api = 35; $api -ge 26; $api--) {
            if (Test-Path -LiteralPath (Join-Path $Sdk "system-images/android-$api/google_apis/x86_64/source.properties") -PathType Leaf) {
                $hasTestImage = $true
                break
            }
        }
        if (-not $hasTestImage) {
            $packages += 'system-images/android-35/google_apis/x86_64'
        }
        $avds = @((Invoke-NativeProbe $android ($cliArgs + @('emulator', 'list'))) | Where-Object { $_ -and $_.Trim() })
        $avdHome = if ($env:ANDROID_AVD_HOME) { $env:ANDROID_AVD_HOME } else { Join-Path $env:USERPROFILE '.android/avd' }
        $missingAvdImages = @()
        $hasWorkingAvd = $false
        foreach ($config in (Get-ChildItem -Path (Join-Path $avdHome '*.avd/config.ini') -File -ErrorAction SilentlyContinue)) {
            $sysDirLine = Select-String -LiteralPath $config.FullName -Pattern '^\s*image\.sysdir\.1\s*=\s*(.+)$' | Select-Object -First 1
            if (-not $sysDirLine) {
                continue
            }
            $relPath = $sysDirLine.Matches[0].Groups[1].Value.Trim().Replace('\', '/').TrimEnd('/')
            if (Test-Path -LiteralPath (Join-Path $Sdk "$relPath/source.properties") -PathType Leaf) {
                $hasWorkingAvd = $true
            } elseif ($relPath -like 'system-images/*' -and ($missingAvdImages -notcontains $relPath)) {
                $missingAvdImages += $relPath
            }
        }
        $hasSystemImages = [bool](Get-ChildItem -Path (Join-Path $Sdk 'system-images/*/*/*/source.properties') -File -ErrorAction SilentlyContinue | Select-Object -First 1)

        if ($avds.Count -gt 0 -and ($hasWorkingAvd -or ($missingAvdImages.Count -eq 0 -and $hasSystemImages))) {
            Write-Host "Reusing existing Android virtual devices: $($avds -join ', ')"
        } else {
            $restoredExistingAvd = $false
            foreach ($imgPkg in $missingAvdImages) {
                $imgCatalog = Invoke-NativeProbe $android ($cliArgs + @('sdk', 'list', '--all', $imgPkg))
                $escapedImg = [regex]::Escape($imgPkg)
                if (@($imgCatalog) | Where-Object { $_ -match "^\s*$escapedImg(\s|$)" }) {
                    Write-Host "`nInstalling missing system image for existing virtual device: $imgPkg"
                    $packages += $imgPkg
                    $restoredExistingAvd = $true
                    break
                }
            }
            if (-not $restoredExistingAvd) {
                foreach ($candidateProfile in @('medium_phone', 'phone')) {
                    if (-not (Test-Path -LiteralPath (Join-Path $avdHome "$candidateProfile.avd") -PathType Container)) {
                        $avdProfileToCreate = $candidateProfile
                        break
                    }
                }
                if ($avdProfileToCreate) {
                    $installAvd = $true
                } else {
                    Write-Host "`nExisting AVDs have no installed system image and default AVD directories already exist under $avdHome."
                }
            }
        }
    }

    $licenseFile = Join-Path $Sdk 'licenses/android-sdk-license'
    $hasLicense = (Test-Path -LiteralPath $licenseFile -PathType Leaf) -and ((Get-Item -LiteralPath $licenseFile).Length -gt 0)
    $isDryRun = ($env:DRY_RUN -ceq 'true' -or $env:DRYRUN -ceq 'true')
    if (($installNdk -or $installAvd -or $packages.Count -gt 0) -and -not $hasLicense -and -not $isDryRun) {
        Write-Host "`nAndroid SDK terms: https://developer.android.com/studio/terms"
        $consent = Read-Host 'Accept these terms and install the Android SDK packages? [y/N]'
        if ($consent -notmatch '^(?i:y|yes)$') {
            throw 'Android SDK terms not accepted. Rerun setup interactively to install the SDK.'
        }
    }

    if ($installNdk) {
        if ($isDryRun -and $android -eq 'android') {
            $packages += 'ndk/<latest>'
        } else {
            $catalog = Invoke-NativeProbe $android ($cliArgs + @('sdk', 'list', '--all', 'ndk/*'))
            $ndkVersions = foreach ($line in @($catalog)) {
                if ($line -match '^\s*ndk/\S+\s+([0-9]+\.[0-9]+\.[0-9]+)(?:\s|$)') {
                    [version]$Matches[1]
                }
            }
            $latestNdk = $ndkVersions | Sort-Object | Select-Object -Last 1
            if (-not $latestNdk) {
                throw "No stable NDK found in the SDK catalog. Check the network or use Android Studio's SDK Manager."
            }
            $packages += "ndk/$latestNdk"
        }
    }

    if ($packages.Count -gt 0) {
        Invoke-SetupCommand $android ($cliArgs + @('sdk', 'install', '--no-downgrade') + $packages)
    }
    if ($installAvd) {
        Invoke-SetupCommand $android ($cliArgs + @('emulator', 'create', $avdProfileToCreate))
        Write-Host 'Enable Windows Hypervisor Platform and hardware virtualization if the emulator requires them.'
    }

    $sdkCliBin = Join-Path $Sdk 'cmdline-tools/latest/bin'
    if (Test-Path -LiteralPath (Join-Path $sdkCliBin 'android.exe') -PathType Leaf) {
        return $sdkCliBin
    }
    if ($android -and $android -ne 'android') {
        return (Split-Path -Parent $android)
    }
}

# Locate Git Bash's cygpath utility if it is on PATH or in a standard Git for Windows install.
function Find-Cygpath {
    $cygpath = Find-Application 'cygpath'
    if ($cygpath) {
        return $cygpath
    }
    $candidates = @()
    $git = Find-Application 'git'
    if ($git) {
        $gitRoot = Split-Path -Parent (Split-Path -Parent $git)
        $candidates += Join-Path $gitRoot 'usr/bin/cygpath.exe'
    }
    if ($env:ProgramFiles) {
        $candidates += Join-Path $env:ProgramFiles 'Git/usr/bin/cygpath.exe'
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += Join-Path ${env:ProgramFiles(x86)} 'Git/usr/bin/cygpath.exe'
    }
    if ($env:LOCALAPPDATA) {
        $candidates += Join-Path $env:LOCALAPPDATA 'Programs/Git/usr/bin/cygpath.exe'
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }
}

# Print copyable Git Bash settings even when setup was launched directly from PowerShell.
function Write-ShellGuidance {
    param([string[]]$PathDirectories)

    Write-Host "`nOpen a new Git Bash session after installation. Add these to its startup file if not already configured:"
    foreach ($name in @('JAVA_HOME', 'ANDROID_HOME', 'CARGO_HOME', 'RUSTUP_HOME')) {
        $value = [Environment]::GetEnvironmentVariable($name)
        if ($value) {
            Write-Host ("export $name='" + $value.Replace('\', '/').Replace("'", "'\''") + "'")
            if ($name -eq 'ANDROID_HOME') {
                Write-Host 'export ANDROID_SDK_ROOT="$ANDROID_HOME"'
            }
        }
    }
    $cygpath = Find-Cygpath
    for ($i = $PathDirectories.Count - 1; $i -ge 0; $i--) {
        $dir = $PathDirectories[$i]
        if ([string]::IsNullOrWhiteSpace($dir)) {
            continue
        }
        $unixPath = if ($cygpath) {
            (Invoke-NativeProbe $cygpath @('-u', $dir) | Select-Object -First 1)
        }
        $entry = if ($unixPath) {
            $unixPath.Trim().Replace('\', '\\').Replace('"', '\"').Replace('$', '\$').Replace('`', '\`')
        } else {
            '$(cygpath -u ''' + $dir.Replace("'", "'\''") + ''')'
        }
        Write-Host ('export PATH="' + $entry + ':$PATH"')
    }
}

# Install Windows development tools from the repository root and report remaining manual steps.
function Initialize-WindowsDev {
    param([switch]$Emulator)

    $versions = Get-AndroidVersions
    $scoop = Initialize-Scoop
    Initialize-WindowsMsvc
    Initialize-WindowsApps $scoop
    $toolchain = 'stable-x86_64-pc-windows-msvc'
    Initialize-WindowsRust $scoop $toolchain
    Initialize-WindowsJdk $scoop $versions.Java
    if (-not (Find-Application 'ktlint')) {
        Invoke-ScoopInstallCommand $scoop @('install', 'ktlint')
    }

    $sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME }
        elseif ($env:ANDROID_SDK_ROOT) { $env:ANDROID_SDK_ROOT }
        else { Join-Path $env:LOCALAPPDATA 'Android/Sdk' }
    $env:ANDROID_HOME = $sdk
    if (-not $env:ANDROID_SDK_ROOT) {
        $env:ANDROID_SDK_ROOT = $sdk
    }
    $androidCliBin = Initialize-WindowsAndroidSdk $sdk $versions.Sdk -Emulator:$Emulator
    $platformTools = Join-Path $sdk 'platform-tools'
    Add-SetupPath $platformTools
    $pathDirectories = @($platformTools, (Join-Path $env:JAVA_HOME 'bin'), (Get-CargoBin), $scoop.Shims)
    if ($androidCliBin) {
        Add-SetupPath $androidCliBin
        $pathDirectories = @($androidCliBin) + $pathDirectories
    }
    Write-Host 'Windows development tool installation steps finished.'
    Write-ShellGuidance $pathDirectories

    $activeToolchain = Invoke-NativeProbe (Find-Application 'rustup') @('show', 'active-toolchain')
    if ($activeToolchain -notlike '*-x86_64-pc-windows-msvc*') {
        Write-Host "`nTo select MSVC for this repository without changing your Rust default, run here:"
        Write-Host "rustup override set $toolchain"
    }
    if (-not (Invoke-NativeProbe (Find-Application 'docker') @('info') -StatusOnly)) {
        Write-Host "`nStart Docker Desktop (or your Docker runtime) before starting the backend."
    }
    Write-Host "`niOS development requires macOS and Xcode. See README.md for database setup."
}

# Print the available Windows setup options.
function Show-SetupHelp {
    Write-Host @'
Usage: .\scripts\setup-dev.ps1 [OPTIONS]

Install the development dependencies on x64 Windows. Run interactively.
Scoop is required. WinGet is used if ShellCheck, NASM, Visual Studio Build Tools, Google Android CLI, or Docker Desktop are missing.

OPTIONS:
    -e | -Emulator    Set up a default Android virtual device if none exists.
    -h | -Help        Display these instructions.
'@
}

# Validate the host and run setup from the repository root.
function Start-WindowsSetup {
    try {
        $architecture = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
        if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT -or $architecture -ne 'AMD64') {
            throw 'This setup script supports x64 Windows only.'
        }
        Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
        try {
            Initialize-WindowsDev -Emulator:$Emulator
        } finally {
            Pop-Location
        }
    } catch {
        [Console]::Error.WriteLine("ERROR: $($_.Exception.Message)")
        exit 1
    }
}

if ($Help) {
    Show-SetupHelp
    return
}
Start-WindowsSetup
