#!/usr/bin/env bash
# Install local Fieldlog development dependencies on macOS or x64 Windows (Git Bash).
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Install the development dependencies on macOS or x64 Windows (Git Bash).
Windows can also run scripts/setup-dev.ps1 directly from PowerShell.
Windows requires Scoop and uses WinGet for ShellCheck, NASM, Visual Studio Build Tools, Google Android CLI,
and Docker Desktop if needed.
Run interactively to review installer prompts and Android SDK licenses. iOS requires macOS.

OPTIONS:
    -e | --emulator    Set up a default Android virtual device if none exists.
    -h | --help        Display these instructions.
    -v | --verbose     Display commands being executed."

# Parse whether to create a default Android emulator if none exists.
parse_args() {
    CREATE_EMULATOR=false
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -e | --emulator) CREATE_EMULATOR=true ;;
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'" ;;
        esac
        shift
    done
}

# Locate or install Homebrew and load its environment into the current shell.
setup_homebrew() {
    local installer
    if command -v brew > /dev/null; then
        BREW=$(command -v brew)
    elif [ -x /opt/homebrew/bin/brew ]; then
        BREW=/opt/homebrew/bin/brew
    elif [ -x /usr/local/bin/brew ]; then
        BREW=/usr/local/bin/brew
    else
        print_magenta "Installing Homebrew..."
        installer=$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)
        /bin/bash -c "$installer"
        if [ -x /opt/homebrew/bin/brew ]; then
            BREW=/opt/homebrew/bin/brew
        elif [ -x /usr/local/bin/brew ]; then
            BREW=/usr/local/bin/brew
        else
            print_error_and_exit "Homebrew not found after installation. Add brew to PATH and rerun."
        fi
    fi
    eval "$("$BREW" shellenv bash)"
}

# Locate or install rustup on macOS and add its proxies to PATH.
setup_rust_macos() {
    local brew_rustup_bin
    RUST_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
    export PATH="$RUST_BIN:$PATH"
    brew_rustup_bin="$("$BREW" --prefix rustup)/bin"
    if ! command -v rustup > /dev/null; then
        run_command "$BREW" install rustup
        RUSTUP_BIN="$brew_rustup_bin"
    elif [ "$(command -v rustup)" -ef "$brew_rustup_bin/rustup" ]; then
        RUSTUP_BIN="$brew_rustup_bin"
    fi
    if [ -n "${RUSTUP_BIN:-}" ]; then
        export PATH="$RUSTUP_BIN:$PATH"
    fi

    setup_rust_toolchain stable aarch64-apple-ios,aarch64-apple-ios-sim,aarch64-linux-android,x86_64-linux-android
}

# Install the Rust toolchain and mobile targets, then rebuild the Cargo utilities with it.
setup_rust_toolchain() {
    local toolchain="$1" targets="$2" tool
    run_command rustup toolchain install "$toolchain" --no-self-update --profile minimal \
        --component clippy,rustfmt,llvm-tools-preview --target "$targets"
    if ! rustup default > /dev/null 2>&1; then
        run_command rustup default "$toolchain"
    fi
    for tool in cargo-ndk cargo-nextest cargo-llvm-cov cargo-deny; do
        run_command rustup run "$toolchain" cargo install "$tool" --locked
    done
    run_command rustup run "$toolchain" cargo install sqlx-cli --locked --no-default-features --features postgres,rustls
}

# Read the JDK and Android platform versions, including from CRLF Gradle files.
read_android_versions() {
    ANDROID_JAVA_VERSION=$(tr -d '\r' < android/app/build.gradle.kts |
        sed -nE 's/^[[:space:]]*languageVersion = JavaLanguageVersion\.of\(([0-9]+)\)$/\1/p')
    ANDROID_COMPILE_SDK=$(tr -d '\r' < android/app/build.gradle.kts | sed -nE 's/^[[:space:]]*compileSdk = ([0-9]+)$/\1/p')
    if [ -z "$ANDROID_JAVA_VERSION" ] || [ -z "$ANDROID_COMPILE_SDK" ]; then
        print_error_and_exit "Could not read the JDK version or compileSdk from the Gradle project."
    fi
}

# Select or install a full Android JDK, rejecting incomplete IDE runtimes.
setup_android_jdk_macos() {
    local java_home="${JAVA_HOME:-}" version="$ANDROID_JAVA_VERSION"
    if ! test_jdk_version "$java_home" "$version"; then
        java_home=$(/usr/libexec/java_home -F -v "$version" 2> /dev/null) || java_home=''
    fi
    if ! test_jdk_version "$java_home" "$version"; then
        run_command "$BREW" install --cask "temurin@$version"
        java_home=$(/usr/libexec/java_home -F -v "$version") ||
            print_error_and_exit "JDK $version not found after installation. Check the installer output and rerun."
    fi
    test_jdk_version "$java_home" "$version" ||
        print_error_and_exit "A full JDK $version with java, javac, and jlink is required. Fix JAVA_HOME and rerun."
    export JAVA_HOME="$java_home"
    export PATH="$JAVA_HOME/bin:$PATH"
}

# Install the Android JDK and missing SDK packages, with an optional default virtual device.
setup_android_sdk_macos() {
    local create_emulator="$1" compile_sdk="$ANDROID_COMPILE_SDK"
    local android ndk_package avds consent
    local packages=() install_ndk=false install_avd=false
    setup_android_jdk_macos

    ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
    export ANDROID_HOME
    export ANDROID_SDK_ROOT="${ANDROID_SDK_ROOT:-$ANDROID_HOME}"
    android="$ANDROID_HOME/cmdline-tools/latest/bin/android"
    if [ -x "$android" ]; then
        ANDROID_CLI_BIN="${android%/*}"
    else
        if ! command -v android > /dev/null; then
            run_command "$BREW" install --cask android-cli
        fi
        android=$(command -v android)
    fi
    local cli=("$android" --no-metrics "--sdk=$ANDROID_HOME")

    if [ ! -x "$ANDROID_HOME/platform-tools/adb" ]; then
        packages+=(platform-tools)
    fi
    if [ ! -f "$ANDROID_HOME/platforms/android-$compile_sdk.0/android.jar" ] &&
        [ ! -f "$ANDROID_HOME/platforms/android-$compile_sdk/android.jar" ]; then
        packages+=("platforms/android-$compile_sdk.0")
    fi
    if [ ! -x "$ANDROID_HOME/build-tools/$compile_sdk.0.0/aapt2" ]; then
        packages+=("build-tools/$compile_sdk.0.0")
    fi
    if [ ! -x "$ANDROID_HOME/emulator/emulator" ]; then
        packages+=(emulator)
    fi
    if [ ! -x "$ANDROID_HOME/cmdline-tools/latest/bin/avdmanager" ]; then
        packages+=(cmdline-tools/latest)
    fi

    if [ -n "${ANDROID_NDK_HOME:-}" ] && [ ! -f "$ANDROID_NDK_HOME/source.properties" ]; then
        print_error_and_exit "ANDROID_NDK_HOME does not point to an installed NDK. Fix it or unset it and rerun."
    fi
    if [ -z "${ANDROID_NDK_HOME:-}" ] && ! compgen -G "$ANDROID_HOME/ndk/*/source.properties" > /dev/null; then
        install_ndk=true
    fi
    if [ "$create_emulator" = true ]; then
        local abi api has_test_image=false
        case "$(uname -m)" in
            arm64 | aarch64) abi=arm64-v8a ;;
            x86_64 | amd64) abi=x86_64 ;;
            *) print_error_and_exit "Unsupported host architecture for the Android test emulator." ;;
        esac
        for ((api = 35; api >= 26; api--)); do
            if [ -f "$ANDROID_HOME/system-images/android-$api/google_apis/$abi/source.properties" ]; then
                has_test_image=true
                break
            fi
        done
        if [ "$has_test_image" = false ]; then
            packages+=("system-images/android-35/google_apis/$abi")
        fi
        avds=$("${cli[@]}" emulator list)
        if [ -z "$avds" ]; then
            install_avd=true
        else
            print_green "Reusing existing Android virtual devices: $avds"
        fi
    fi
    # Android CLI records the SDK license during installation without prompting.
    if { [ "$install_ndk" = true ] || [ "$install_avd" = true ] || [ "${#packages[@]}" -gt 0 ]; } &&
        [ ! -s "$ANDROID_HOME/licenses/android-sdk-license" ]; then
        printf '\nAndroid SDK terms: https://developer.android.com/studio/terms\nAccept these terms and install the Android SDK packages? [y/N] '
        if ! read -r consent || [[ "$consent" != [yY] && "$consent" != [yY][eE][sS] ]]; then
            print_error_and_exit "Android SDK terms not accepted. Rerun setup interactively to install the SDK."
        fi
    fi
    if [ "$install_ndk" = true ]; then
        ndk_package=$("${cli[@]}" sdk list --all 'ndk/*' |
            awk '$1 ~ /^ndk\// && $2 ~ /^[0-9]+\.[0-9]+\.[0-9]+$/ {print $2}' |
            sort -V | sed -n '$p')
        if [ -z "$ndk_package" ]; then
            print_error_and_exit "No stable NDK found in the SDK catalog. Check the network or use Android Studio’s SDK Manager."
        fi
        packages+=("ndk/$ndk_package")
    fi
    if [ "${#packages[@]}" -gt 0 ]; then
        run_command "${cli[@]}" sdk install --no-downgrade "${packages[@]}"
    fi
    if [ "$install_avd" = true ]; then
        run_command "${cli[@]}" emulator create medium_phone
    fi
}

# Set up the macOS development environment and print persistent shell configuration.
setup_dev_macos() {
    local create_emulator="$1"
    setup_homebrew
    if ! xcode-select -p > /dev/null 2>&1; then
        run_command xcode-select --install
        print_error_and_exit "Finish installing the Xcode Command Line Tools, then rerun this script."
    fi
    run_command "$BREW" install curl gh libpq ripgrep jq prek shfmt shellcheck uv xcodegen xcbeautify swiftformat ktlint
    if ! docker compose version > /dev/null 2>&1 &&
        [ ! -d /Applications/Docker.app ] && [ ! -d "$HOME/Applications/Docker.app" ]; then
        run_command "$BREW" install --cask docker-desktop
    fi
    if [ ! -d '/Applications/Android Studio.app' ] && [ ! -d "$HOME/Applications/Android Studio.app" ]; then
        run_command "$BREW" install --cask android-studio
    fi
    setup_rust_macos
    setup_android_sdk_macos "$create_emulator"

    print_green "Development tools installed."
    printf '\nAdd these to your shell startup file if not already configured:\n'
    printf "eval \"\$(%q shellenv)\"\n" "$BREW"
    printf "export PATH=%q:\$PATH\n" "$("$BREW" --prefix curl)/bin"
    printf "export PATH=%q:\$PATH\n" "$("$BREW" --prefix libpq)/bin"
    if [ -n "${RUSTUP_BIN:-}" ]; then
        printf "export PATH=%q:\$PATH\n" "$RUSTUP_BIN"
    fi
    printf "export PATH=%q:\$PATH\n" "$RUST_BIN"
    printf 'export JAVA_HOME=%q\n' "$JAVA_HOME"
    printf "export PATH=\"\$JAVA_HOME/bin:\$PATH\"\n"
    printf 'export ANDROID_HOME=%q\n' "$ANDROID_HOME"
    printf "export ANDROID_SDK_ROOT=\"\$ANDROID_HOME\"\n"
    printf "export PATH=\"\$ANDROID_HOME/platform-tools:\$PATH\"\n"
    if [ -n "${ANDROID_CLI_BIN:-}" ]; then
        printf "export PATH=%q:\$PATH\n" "$ANDROID_CLI_BIN"
    fi
    if ! xcrun --sdk iphoneos --show-sdk-path > /dev/null 2>&1; then
        printf '\nFor iOS, install and open Xcode, finish first-launch setup, and select it in Xcode Settings → Locations.\n'
    fi
    if ! docker info > /dev/null 2>&1; then
        printf '\nStart Docker Desktop (or your Docker runtime) before starting the backend.\n'
    fi
    printf '\nSee README.md for database setup and the platform READMEs for simulator and device setup.\n'
}

# Dispatch from Git Bash with native paths and leave Windows setup to PowerShell.
setup_dev_windows() (
    local powershell script variable native_path env_exclusions="${MSYS2_ENV_CONV_EXCL:-}"
    local native_variables=(SCOOP XDG_CONFIG_HOME CARGO_HOME RUSTUP_HOME JAVA_HOME ANDROID_HOME ANDROID_SDK_ROOT ANDROID_NDK_HOME)
    if [ "$(uname -m)" != x86_64 ]; then
        print_error_and_exit "Windows setup currently targets x64 Git Bash."
    fi
    check_command cygpath "Run Windows setup from Git Bash (cygpath is required)."
    if command -v pwsh > /dev/null; then
        powershell=pwsh
    elif command -v powershell.exe > /dev/null; then
        powershell=powershell.exe
    else
        print_error_and_exit "PowerShell (pwsh or powershell.exe) is required for Windows setup."
    fi
    script=$(cygpath -aw "$REPO_ROOT/scripts/setup-dev.ps1")
    if [ "$1" = true ]; then
        set -- -Emulator
    else
        set --
    fi
    for variable in "${native_variables[@]}"; do
        if [ -n "${!variable:-}" ]; then
            native_path=$(cygpath -aw "${!variable}")
            export "$variable=$native_path"
            if [ "$env_exclusions" != '*' ]; then
                env_exclusions="${env_exclusions:+$env_exclusions;}$variable="
            fi
        fi
    done
    MSYS2_ARG_CONV_EXCL='*' MSYS2_ENV_CONV_EXCL="$env_exclusions" \
        "$powershell" -NoProfile -ExecutionPolicy Bypass -File "$script" "$@"
)

# Set up the development tools for the supported platform.
setup_development_tools() {
    cd "$REPO_ROOT"
    case "$BASH_PLATFORM" in
        mac)
            read_android_versions
            setup_dev_macos "$CREATE_EMULATOR"
            ;;
        windows)
            setup_dev_windows "$CREATE_EMULATOR"
            ;;
        *) print_error_and_exit "This setup script supports macOS and x64 Windows (Git Bash)." ;;
    esac
}

parse_args "$@"
setup_development_tools
run_command bash ./scripts/setup-local-env.sh
