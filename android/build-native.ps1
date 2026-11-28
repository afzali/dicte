# Builds the Rust recogniser for Android and copies it, with the speech models, into the app.
#
#   .\build-native.ps1                # arm64 phones and the x86_64 emulator
#   .\build-native.ps1 -Abis arm64-v8a
#   .\build-native.ps1 -Model en-fa     # pack another speech model
#
# Needs: the Android NDK (through Android Studio's SDK manager) and the Rust targets
#   rustup target add aarch64-linux-android x86_64-linux-android

param(
    [string[]]$Abis = @('arm64-v8a', 'x86_64'),
    [int]$Api = 26,
    # The speech model packed into the app: Korsi, the English + Persian model fine-tuned for Dicte.
    [string]$Model = 'en-fa-korsi-v4'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } elseif ($env:ANDROID_SDK_ROOT) { $env:ANDROID_SDK_ROOT } else { "$env:LOCALAPPDATA\Android\Sdk" }
$ndk = if ($env:ANDROID_NDK_HOME) { $env:ANDROID_NDK_HOME } else {
    Get-ChildItem "$sdk\ndk" -Directory | Sort-Object { [version]$_.Name } | Select-Object -Last 1 -ExpandProperty FullName
}
if (-not $ndk -or -not (Test-Path $ndk)) { throw "Android NDK not found. Install it from Android Studio's SDK manager." }
$bin = "$ndk\toolchains\llvm\prebuilt\windows-x86_64\bin"

$targets = @{
    'arm64-v8a'   = @{ triple = 'aarch64-linux-android';   clang = "aarch64-linux-android$Api-clang.cmd" }
    'x86_64'      = @{ triple = 'x86_64-linux-android';    clang = "x86_64-linux-android$Api-clang.cmd" }
    'armeabi-v7a' = @{ triple = 'armv7-linux-androideabi'; clang = "armv7a-linux-androideabi$Api-clang.cmd" }
}

foreach ($abi in $Abis) {
    $t = $targets[$abi]
    if (-not $t) { throw "Unknown ABI $abi" }
    $var = 'CARGO_TARGET_' + $t.triple.ToUpper().Replace('-', '_') + '_LINKER'
    Set-Item "env:$var" "$bin\$($t.clang)"
    Write-Host "Building $abi"
    cargo build --release -p dicte-android --target $t.triple --manifest-path "$root\Cargo.toml"
    if ($LASTEXITCODE -ne 0) { throw "cargo failed for $abi" }
    $out = "$PSScriptRoot\app\src\main\jniLibs\$abi"
    New-Item -ItemType Directory -Force $out | Out-Null
    Copy-Item "$root\target\$($t.triple)\release\libdicte_android.so" $out -Force
}

# The models travel inside the app so it works offline from the first launch.
$assets = "$PSScriptRoot\app\src\main\assets\models"
New-Item -ItemType Directory -Force $assets | Out-Null
# One speech model ($Model) and the voice detector; a model packed by an earlier build goes.
$models = Get-ChildItem "$root\models" -File | Where-Object { $_.Name -match "^$([regex]::Escape($Model))\.tzf(\.gz)?$|^silero_vad\.onnx(\.gz)?$" }
if (-not ($models | Where-Object { $_.Name -like "$Model.tzf*" })) { throw "$Model.tzf(.gz) is not in $root\models; see models\README.md" }
Get-ChildItem $assets -File | Where-Object { $_.Name -match '\.tzf(\.gz)?$' -and $_.Name -notlike "$Model.tzf*" } | Remove-Item -Force
$models | Copy-Item -Destination $assets -Force

# The speaker models (voice recording, "only my voice", speaker labels), if present.
$speaker = "$root\models\speaker"
if (Test-Path $speaker) {
    $out = "$PSScriptRoot\app\src\main\assets\speaker"
    New-Item -ItemType Directory -Force $out | Out-Null
    Get-ChildItem $speaker -File | Copy-Item -Destination $out -Force
}
Write-Host "Done: $($Abis -join ', '); models: $($models.Name -join ', ')"
