"""Rebuilds the files of Vocalis's `local-models-1` release from their sources.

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

    from onnxruntime.quantization import QuantType, quantize_dynamic

    quantize_dynamic(
        str(bn / "encoder.onnx"),
        str(out / "bn-vosk-encoder.int8.onnx"),
        weight_type=QuantType.QInt8,
        op_types_to_quantize=["MatMul"],
    )

    for name, (url, digest) in LICENCES.items():
        fetch(url, out / name, None, digest)

    shutil.rmtree(work)
    bad = [n for n, d in EXPECTED.items() if sha256(out / n) != d]
    for n in EXPECTED:
        print(sha256(out / n), (out / n).stat().st_size, n)
    if bad:
        sys.exit("Different from local.rs: " + ", ".join(bad))
    print("All files match local.rs.")


if __name__ == "__main__":
    main()
