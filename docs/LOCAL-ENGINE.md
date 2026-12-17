# Speech to text on this PC

Vocalis normally sends your voice to Gemini. With **Settings > Speech to text >
On this PC** it writes your voice on your own computer instead: with
[whisper.cpp](https://github.com/ggml-org/whisper.cpp) and OpenAI's Whisper
models for every language, and with
[sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) and smaller models made
for one language (English and Bangla) where those are better. Gemini stays the default; the local engine is for people who want the
recording to stay on their PC, who are offline, or who have no API key.

## What changes

| | Gemini (default) | On this PC |
|---|---|---|
| Where the recording goes | Gemini, with your key | Nowhere: written on your PC |
| Internet and API key | Needed | Not needed |
| Words while you talk | Yes (live caption, hands-free typing) | No: written after you stop |
| Clean-up and translation | Gemini | The writing model, given the **text** only, when you have a key; without one the words are typed as heard |
| Languages | 100+ | 99 (Whisper's list); measured good for English and Bangla |
| File transcription, Ask Mode, commands | Gemini | Gemini |

A spoken command is written on your PC first; only its text goes to the
writing model. If the local engine cannot write a dictation (the model is not
downloaded, say), Vocalis shows the error. It never sends the recording to
Gemini instead.

## Models

For every language:

| Model | Download | Good for |
|---|---|---|
| Whisper tiny | 31 MB | Very old PCs. Makes more mistakes. |
| Whisper base | 57 MB | Most PCs. The suggestion unless the PC is recent. |
| Whisper small | 181 MB | The most accurate. Suggested with AVX2, 8+ threads and 8 GB of memory. |

The first Whisper download adds its engine, about 2 MB, built for your
processor (AVX2, AVX or SSE4.2).

For one language, faster and more accurate:

| Model | Download | Language |
|---|---|---|
| Moonshine tiny | 42 MB | English. As accurate as Whisper base and about 9 times faster. |
| Vosk small | 28 MB | Bangla, in Bangla letters. Whisper cannot write Bangla (see below). |

The first of these adds their engine, sherpa-onnx with onnxruntime, about 18 MB.

**Automatic** (the default choice) picks among the downloaded models by the
languages you chose under Language: Bangla among them goes to the Bangla
model; English alone goes to Moonshine, or to Whisper small on a PC that runs
it and has it; anything else goes to Whisper. Settings shows, for each of your
languages, how the model in use writes it: good or poor (measured), not
measured (try it with your voice), not written here, or, for a one-language
model, in that model's own letters. With Bangla and English both chosen,
Automatic uses the Bangla model, which writes English words in Bangla
letters; for speech that mixes the two, choose a Whisper model or Gemini. You
can also choose one model yourself, and deleting the last model that needs an
engine deletes the engine too. Settings shows the suggestion for your PC and
a **Test speed** button that times 10 seconds of speech.

Quality Lab compares **On this PC** with the Gemini engines on your own
corrected dictations once a local model is downloaded.

The models are the quantized (q5_1) files from
[ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp) on
Hugging Face, pinned to one commit. The engine is built by Vocalis from
whisper.cpp tag `b5907` and published on the
[`whisper-runtime-b5907`](https://github.com/vocalis-labs/vocalis/releases/tag/whisper-runtime-b5907)
release.

The one-language models and their engine are on the
[`local-models-1`](https://github.com/vocalis-labs/vocalis/releases/tag/local-models-1)
release, with their licences: sherpa-onnx 2.0.4 (Apache-2.0) built with the
static C runtime, onnxruntime 1.28.2 (MIT), Moonshine tiny English (MIT,
Useful Sensors), and alphacep's small streaming Bangla model (Apache-2.0)
with its encoder's matrix weights quantized to 8 bits (91 MB to 26 MB, same
accuracy and speed). `scripts/local-models/prepare.py` rebuilds every file bit
for bit from its pinned source.

## Safety

- Every file has its size and SHA-256 written into Vocalis
  (`src-tauri/src/local.rs`). A download is written to a `.part` file, checked
  and only then put in place; a file that does not match is discarded.
- The engine is checked again before every load; a model is checked again
  whenever its size or time on disk changes.
- Files live in `%LOCALAPPDATA%\app.vocalis.desktop\local`, which only your
  Windows account can write to. The engine is loaded by its full path, and
  Windows looks for its dependencies only in that folder and System32.
- The Whisper engine is one self-contained file: whisper.cpp's ggml library and
  the C runtime are linked in, so it needs no Visual C++ Redistributable and
  imports only KERNEL32 and ADVAPI32. The sherpa-onnx engine is two files
  built the same way (sherpa-onnx imports onnxruntime and KERNEL32;
  onnxruntime only Windows' own libraries), loaded onnxruntime first. There is
  no GPU code.
- Before using an engine, Vocalis checks that it is the version its settings
  structures were written for, and the tests check those structures' layout.
- A cut-off download continues where it stopped. Downloads use HTTPS only, and
  Vocalis checks free disk space first.

## Using little of your PC

- The model loads when you start talking (so writing starts at once when you
  stop) and leaves memory 5 minutes after the last dictation.
- It uses half the processor threads Windows lets Vocalis run on, at most 4
  (both engines).
  A PC with 2 cores and 4 threads uses 2; one with 2 threads uses 1. This is
  measured, not only polite: whisper.cpp's threads wait for each other by
  spinning, and when they fill every processor any other work stalls them
  all. Limited to 2 processors, 2 threads took over 60 seconds for what 1
  thread wrote in 2.2; with half the processors free, 2 threads on 4 took
  1.2 seconds and 4 on 12 took 0.6.
- Whisper listens in 30-second windows. For a short dictation Vocalis gives it
  a shorter window (at least about 10 seconds), which made base and small
  about three times faster with the same accuracy in our measurements. Tiny
  repeats itself with a short window, so it always gets the full one. If the
  text ever ends by repeating a phrase, the dictation is written again with the
  full window.
- Your dictionary words are given to Whisper so it spells names your way.

## Measurements

80 two-second English recordings (20 sentences, two Windows voices, said as
statements and as questions), on an Intel Core i5-14400 with 4 threads:

| Model | Word error rate | Time per recording |
|---|---|---|
| tiny (full window) | 3.3% | 0.61 s |
| base (full window) | 1.4% | 1.42 s |
| base (shorter window) | 1.6% | 0.45 s |
| small (full window) | 0.0% | 5.39 s |
| small (shorter window) | 0.0% | 1.74 s |

A 12-second recording of five sentences took base 1.7 s and small 5.7 s with 2
threads. A weak PC is several times slower, which is why base is the usual
suggestion. Synthetic voices are easier than real ones, and accuracy differs a
lot by language: try it with your own voice, and keep Gemini for languages
where the local engine is not good enough for you.

Moonshine tiny on the same 80 recordings, 2 threads: 1.9% word error rate,
0.05 s per recording, 0.9 s to load.

Bangla, 30 real recordings from the FLEURS test set (`bn_in`, dev split),
punctuation removed before scoring:

| Model | Word error rate | Character error rate | Note |
|---|---|---|---|
| Whisper base | 111% | 108% | Writes Bangla in Latin letters |
| Whisper small | 110.5% | 107.8% | Writes Devanagari |
| Vosk small, original | 19.3% | 5.8% | |
| Vosk small, all of it 8-bit | 19.8% | 5.4% | 3.7 times slower |
| Vosk small, matrix weights 8-bit | 19.1% | 5.8% | Same speed, 26 MB encoder: the one Vocalis uses |

Through Vocalis, the Bangla model took 0.3 to 0.6 s per recording on 2
threads and 3.7 s to load, so it loads when you start talking. It writes
English words said within Bangla in Bangla letters.

## Rebuilding the engines

`scripts/whisper-runtime/build.ps1` builds the three engine files from a
whisper.cpp checkout with Visual Studio 2022 and CMake, and prints their
SHA-256. Updating whisper.cpp means rebuilding, publishing a new
`whisper-runtime-<tag>` release, and updating `WHISPER_TAG`, the hashes in
`local.rs` and the structures in `whisper.rs` (the layout test checks them).
