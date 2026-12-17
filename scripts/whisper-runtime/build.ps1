# Builds Vocalis's local speech runtime: whisper.dll for three CPU levels.
#   powershell -File scripts/whisper-runtime/build.ps1 -Source <whisper.cpp checkout> -Out <folder>
# Needs Visual Studio 2022 (C++ workload) and CMake 3.20 or newer. The tag
# Vocalis pins is in src-tauri/src/local.rs (WHISPER_TAG); check it out first:
#   git clone --depth 1 --branch <tag> https://github.com/ggml-org/whisper.cpp
param(
  [Parameter(Mandatory)] [string] $Source,
  [Parameter(Mandatory)] [string] $Out,
  [string] $CMake = 'cmake'
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
# x64-v1 machines have SSE4.2 at most; Sandy/Ivy Bridge add AVX; Haswell and
# later (and AMD Zen) add AVX2, FMA and F16C, which MSVC's /arch:AVX2 implies.
$variants = [ordered]@{
  'sse42' = @('-DGGML_SSE42=ON', '-DGGML_AVX=OFF', '-DGGML_AVX2=OFF', '-DGGML_BMI2=OFF', '-DGGML_AVX512=OFF')
  'avx'   = @('-DGGML_SSE42=ON', '-DGGML_AVX=ON',  '-DGGML_AVX2=OFF', '-DGGML_BMI2=OFF', '-DGGML_AVX512=OFF')
  'avx2'  = @('-DGGML_SSE42=ON', '-DGGML_AVX=ON',  '-DGGML_AVX2=ON',  '-DGGML_BMI2=ON',  '-DGGML_AVX512=OFF')
}
New-Item -ItemType Directory -Force $Out | Out-Null
$Source = (Resolve-Path $Source).Path
foreach ($v in $variants.Keys) {
  $build = Join-Path $Out "build-$v"
  & $CMake -S $here -B $build -G 'Visual Studio 17 2022' -A x64 "-DWHISPER_SRC=$Source" `
    '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW' '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded' $variants[$v]
  if ($LASTEXITCODE) { throw "configure $v failed" }
  & $CMake --build $build --config Release --target vocalis_whisper --parallel
  if ($LASTEXITCODE) { throw "build $v failed" }
  $dll = Join-Path $Out "whisper-$v.dll"
  Copy-Item (Join-Path $build 'Release\whisper.dll') $dll -Force
  '{0}  {1}' -f (Get-FileHash $dll -Algorithm SHA256).Hash.ToLower(), (Split-Path $dll -Leaf)
}
