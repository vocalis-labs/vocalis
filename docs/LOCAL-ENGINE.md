# Speech to text on this PC

Vocalis normally sends your voice to Gemini. With **Settings > Speech to text >
On this PC** it writes your voice on your own computer instead, with
[whisper.cpp](https://github.com/ggml-org/whisper.cpp) and OpenAI's Whisper
models. Gemini stays the default; the local engine is for people who want the
recording to stay on their PC, who are offline, or who have no API key.

## What changes

| | Gemini (default) | On this PC |
|---|---|---|
| Where the recording goes | Gemini, with your key | Nowhere: written on your PC |
| Internet and API key | Needed | Not needed |
| Words while you talk | Yes (live caption, hands-free typing) | No: written after you stop |
| Clean-up and translation | Gemini | The writing model, given the **text** only, when you have a key; without one the words are typed as heard |
| Languages | 100+ | 99 (Whisper's list) |
| File transcription, Ask Mode, commands | Gemini | Gemini |

A spoken command is written on your PC first; only its text goes to the
writing model. If the local engine cannot write a dictation (the model is not
downloaded, say), Vocalis shows the error. It never sends the recording to
Gemini instead.

## Models

| Model | Download | Good for |
|---|---|---|
| Whisper tiny | 31 MB | Very old PCs. Makes more mistakes. |
| Whisper base | 57 MB | Most PCs. The suggestion unless the PC is recent. |
| Whisper small | 181 MB | The most accurate. Suggested with AVX2, 8+ threads and 8 GB of memory. |

The first download adds the engine itself, about 2 MB, built for your
processor (AVX2, AVX or SSE4.2). Settings shows the suggestion for your PC
and a **Test speed** button that times 10 seconds of speech.

The models are the quantized (q5_1) files from
[ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp) on
Hugging Face, pinned to one commit. The engine is built by Vocalis from
whisper.cpp tag `b5907` and published on the
[`whisper-runtime-b5907`](https://github.com/vocalis-labs/vocalis/releases/tag/whisper-runtime-b5907)
release.

## Safety

- Every file has its size and SHA-256 written into Vocalis
  (`src-tauri/src/local.rs`). A download is written to a `.part` file, checked
  and only then put in place; a file that does not match is discarded.
- The engine is checked again before every load; a model is checked again
  whenever its size or time on disk changes.
- Files live in `%LOCALAPPDATA%\app.vocalis.desktop\local`, which only your
  Windows account can write to. The engine is loaded by its full path, and
  Windows looks for its dependencies only in that folder and System32.
- The engine is one self-contained file: whisper.cpp's ggml library and the C
  runtime are linked in, so it needs no Visual C++ Redistributable and imports
  only KERNEL32 and ADVAPI32. There is no GPU code.
- Before using the engine, Vocalis checks that its settings structures have the
  exact layout it was built for, and refuses an engine that differs.
- A cut-off download continues where it stopped. Downloads use HTTPS only, and
  Vocalis checks free disk space first.

## Using little of your PC

- The model loads when you start talking (so writing starts at once when you
  stop) and leaves memory 5 minutes after the last dictation.
- It uses half the processor threads Windows lets Vocalis run on, at most 4.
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

## Rebuilding the engine

`scripts/whisper-runtime/build.ps1` builds the three engine files from a
whisper.cpp checkout with Visual Studio 2022 and CMake, and prints their
SHA-256. Updating whisper.cpp means rebuilding, publishing a new
`whisper-runtime-<tag>` release, and updating `WHISPER_TAG`, the hashes in
`local.rs` and the structures in `whisper.rs` (the layout test checks them).
