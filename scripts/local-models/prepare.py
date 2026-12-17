"""Rebuilds the files of Vocalis's `local-models-1` to `local-models-3` releases
from their sources.

    pip install onnxruntime==1.31.1 onnx==1.23.2
    python scripts/local-models/prepare.py <empty output folder>

Every source is pinned by size and SHA-256 and checked before use. The output
must match the hashes in src-tauri/src/local.rs; the script says if it does not.

What it does:
- the sherpa-onnx 2.0.4 Windows library (static C runtime build, so no Visual
  C++ redistributable is needed): onnxruntime.dll and sherpa-onnx-c-api.dll;
- Moonshine tiny English (sherpa-onnx's quantized .ort export), renamed;
- Vosk's small streaming Bangla zipformer: the encoder's MatMul weights are
  quantized to 8 bits (91 MB to 26 MB). Measured on 30 FLEURS bn_in clips:
  WER 19.1% against 19.3% for the original, at the same speed. Quantizing
  every operator was 3.7 times slower, so only MatMul is;
- the licences of all of them.

local-models-2 (in a subfolder of that name): Parakeet TDT 0.6B v3 (NVIDIA,
CC-BY-4.0) and Omnilingual ASR 300M CTC v2 (Meta, Apache-2.0), as sherpa-onnx
exported and quantized them, renamed, with their model cards and licence.

local-models-3 (in a subfolder of that name): Silero VAD v4 (MIT), as
sherpa-onnx exported it, with its licence: the speech detector for
hands-free pauses.
"""

import hashlib
import shutil
import sys
import tarfile
import urllib.request
from pathlib import Path

ASR = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/"
LIB = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/"
SOURCES = {
    "lib": (
        LIB + "sherpa-onnx-v2.0.4-win-x64-shared-MT-MinSizeRel-no-tts-lib.tar.bz2",
        7_168_064,
        "b4bd82e3e7aa3ea41e1f2f086fbcf6bc0189dbef86e7fd1cfc813c90e434e302",
    ),
    "moonshine": (
        ASR + "sherpa-onnx-moonshine-tiny-en-quantized-2026-02-27.tar.bz2",
        29_858_559,
        "9ec31b342d8fa3240c3b81b8f82e1cf7e3ac467c93ca5a999b741d5887164f8d",
    ),
    "bn": (
        ASR + "sherpa-onnx-streaming-zipformer-bn-vosk-2026-02-09.tar.bz2",
        87_289_525,
        "1bc89d81ee33ba7ddef8454736aeeb55e3cc1593274272485c6da342202b4b18",
    ),
    "parakeet": (
        ASR + "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        488_251_891,
        "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1",
    ),
    "omnilingual": (
        ASR + "sherpa-onnx-omnilingual-asr-1600-languages-300M-ctc-v2-int8-2026-02-05.tar.bz2",
        292_313_120,
        "951b32409aade32bd525310bb39e9666773ba3fc611a39e817f620936d76c631",
    ),
}
LICENCES = {
    "sherpa-onnx-LICENSE.txt": (
        "https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/v2.0.4/LICENSE",
        "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    ),
    "onnxruntime-LICENSE.txt": (
        "https://raw.githubusercontent.com/microsoft/onnxruntime/v1.28.2/LICENSE",
        "2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c",
    ),
    "onnxruntime-ThirdPartyNotices.txt": (
        "https://raw.githubusercontent.com/microsoft/onnxruntime/v1.28.2/ThirdPartyNotices.txt",
        "0e07b95f3a8d6230037707c5c4a2b554d12c4cb67369669ac255635528ffcee2",
    ),
    "vosk-model-small-streaming-bn-README.md": (
        "https://huggingface.co/alphacep/vosk-model-small-streaming-bn/raw/"
        "501097ae5257e5859d7956b50e4ba53a3f2be106/README.md",
        "345822b8a857633df1d73eab322e05fa074bec4eb769c2e624053d949665922e",
    ),
}
# local-models-3: single files, pinned the same way.
VAD = {
    "silero_vad.onnx": (
        ASR + "silero_vad.onnx",
        643_854,
        "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
    ),
    "silero-vad-LICENSE.txt": (
        "https://raw.githubusercontent.com/snakers4/silero-vad/"
        "caddb3b7ce1dee88a14d5621a0e9a8fdeb2c2c48/LICENSE",
        None,
        "2e63e9a38b6e8fc0c7bc37ce174caca1862870856c6daf5697cfb785e925520b",
    ),
}
# What local.rs expects.
EXPECTED = {
    "onnxruntime.dll": "6d1f09122e4337740564c01dcb342491e768c27c9bd19d32bc56f41d0d9671c8",
    "sherpa-onnx-c-api.dll": "78e437a937b9d9b56c7002dc201762e4a8a41cb172f594392af18c60d1ddac1f",
    "moonshine-tiny-en-encoder.ort": "94e90a4654fc45cdfedb77c4c08e1739f48862998e58fada384b25118134f221",
    "moonshine-tiny-en-decoder.ort": "cf524c4862d36e9e5ab032eddc73637efd822d70e868ac575cf1a46e1e4708a0",
    "moonshine-tiny-en-tokens.txt": "2870d843e14c1e187bf1913a521562a63b53933814bd7f2145120468f494a049",
    "bn-vosk-encoder.int8.onnx": "8457d3a60b2baf0cf98079f3480ef7f192f62b0f7c6312dd181f9cf36869449a",
    "bn-vosk-decoder.onnx": "fc03e8ca154593b95748198a56de115d4e6048d97c41692f93dfefb05f3693b4",
    "bn-vosk-joiner.onnx": "1df7319f4f9c36d7130cacaf629e1d52e904070e7a14bca9d4f209edeb162da6",
    "bn-vosk-tokens.txt": "6f3a4d64d7da07e7dd7f3fd679e07607be3ec149d1b807726dbb8bbcc80a9fe1",
}
EXPECTED_2 = {
    "parakeet-v3-encoder.int8.onnx": "269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8",
    "parakeet-v3-decoder.int8.onnx": "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
    "parakeet-v3-joiner.int8.onnx": "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
    "parakeet-v3-tokens.txt": "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    "omnilingual-300m.int8.onnx": "e3042b2f3b3ef0af2211bf99d2b4bf94a21f5ac0e9898827e7dd6d003a860e91",
    "omnilingual-300m-tokens.txt": "7d99997ef207ff14c2cfe825f2aa037528ea250113cc3c6392bfe49326884ba6",
}


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def fetch(url, dest, size, digest):
    if not (dest.exists() and dest.stat().st_size == size and sha256(dest) == digest):
        print("download", url)
        urllib.request.urlretrieve(url, dest)
    if size is not None and dest.stat().st_size != size:
        sys.exit(f"{dest.name}: unexpected size")
    if sha256(dest) != digest:
        sys.exit(f"{dest.name}: unexpected SHA-256")


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1]).resolve()
    work = out / "_sources"
    work.mkdir(parents=True, exist_ok=True)

    folders = {}
    for key, (url, size, digest) in SOURCES.items():
        archive = work / url.rsplit("/", 1)[1]
        fetch(url, archive, size, digest)
        with tarfile.open(archive) as t:
            # "data" refuses links, absolute paths and paths that leave the folder.
            t.extractall(work, filter="data")
        folders[key] = work / archive.name.removesuffix(".tar.bz2")

    lib = folders["lib"] / "lib"
    moon = folders["moonshine"]
    bn = folders["bn"]
    copies = {
        "onnxruntime.dll": lib / "onnxruntime.dll",
        "sherpa-onnx-c-api.dll": lib / "sherpa-onnx-c-api.dll",
        "moonshine-tiny-en-encoder.ort": moon / "encoder_model.ort",
        "moonshine-tiny-en-decoder.ort": moon / "decoder_model_merged.ort",
        "moonshine-tiny-en-tokens.txt": moon / "tokens.txt",
        "moonshine-LICENSE.txt": moon / "LICENSE",
        "bn-vosk-decoder.onnx": bn / "decoder.onnx",
        "bn-vosk-joiner.onnx": bn / "joiner.onnx",
        "bn-vosk-tokens.txt": bn / "tokens.txt",
    }
    for name, src in copies.items():
        shutil.copyfile(src, out / name)

    out2 = out / "local-models-2"
    out2.mkdir(exist_ok=True)
    para = folders["parakeet"]
    omni = folders["omnilingual"]
    copies2 = {
        "parakeet-v3-encoder.int8.onnx": para / "encoder.int8.onnx",
        "parakeet-v3-decoder.int8.onnx": para / "decoder.int8.onnx",
        "parakeet-v3-joiner.int8.onnx": para / "joiner.int8.onnx",
        "parakeet-v3-tokens.txt": para / "tokens.txt",
        "parakeet-v3-README.md": para / "README.md",
        "omnilingual-300m.int8.onnx": omni / "model.int8.onnx",
        "omnilingual-300m-tokens.txt": omni / "tokens.txt",
        "omnilingual-LICENSE.txt": omni / "LICENSE",
        "omnilingual-README.md": omni / "README.md",
    }
    for name, src in copies2.items():
        shutil.copyfile(src, out2 / name)

    from onnxruntime.quantization import QuantType, quantize_dynamic

    quantize_dynamic(
        str(bn / "encoder.onnx"),
        str(out / "bn-vosk-encoder.int8.onnx"),
        weight_type=QuantType.QInt8,
        op_types_to_quantize=["MatMul"],
    )

    for name, (url, digest) in LICENCES.items():
        fetch(url, out / name, None, digest)

    out3 = out / "local-models-3"
    out3.mkdir(exist_ok=True)
    for name, (url, size, digest) in VAD.items():
        fetch(url, out3 / name, size, digest)

    shutil.rmtree(work)
    files = [(out / n, d) for n, d in EXPECTED.items()]
    files += [(out2 / n, d) for n, d in EXPECTED_2.items()]
    files += [(out3 / n, d) for n, (_, _, d) in VAD.items()]
    bad = [f.name for f, d in files if sha256(f) != d]
    for f, _ in files:
        print(sha256(f), f.stat().st_size, f.relative_to(out))
    if bad:
        sys.exit("Different from local.rs: " + ", ".join(bad))
    print("All files match local.rs.")


if __name__ == "__main__":
    main()
